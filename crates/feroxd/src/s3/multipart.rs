//! Objects sent in parts. Each part is a file in a hidden folder of the share, one folder per upload; putting them
//! together adds the others at the end of the first, one after the other (each is deleted once added, so the disk
//! holds the object once, not twice). An upload nobody went on with for a day is given up.

use super::S3Error;
use super::objects::{About, WORK, etag, make_folders, put_in_place};
use crate::files::{FileError, Owner, Share, Stat};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom, Write};

/// The highest number of a part.
pub const MAX_PART: u32 = 10_000;

/// What is kept of an upload.
#[derive(Debug, Serialize, Deserialize)]
pub struct Upload {
    #[serde(skip)]
    pub id: String,
    pub user: String,
    pub key: String,
    pub created: i64,
    about: About,
}

fn no_upload() -> S3Error {
    S3Error::new(
        StatusCode::NOT_FOUND,
        "NoSuchUpload",
        "this upload does not exist: it was finished, given up, or never begun",
    )
}

fn folder(id: &str) -> Result<String, S3Error> {
    if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(format!("{WORK}/u-{id}"))
    } else {
        Err(no_upload())
    }
}

/// Begins an upload. Gives its identifier.
///
/// # Errors
/// If the disk refuses.
pub fn begin(
    share: &Share,
    key: &str,
    user: &str,
    owner: Owner,
    about: About,
) -> Result<String, S3Error> {
    let id = crate::uploads::Uploads::new_id().map_err(|e| S3Error::io(&e))?;
    let dir = folder(&id)?;
    let text = serde_json::to_vec(&Upload {
        id: String::new(),
        user: user.to_owned(),
        key: key.to_owned(),
        created: feroxd_core::time::now(),
        about,
    })
    .map_err(|e| S3Error::io(&e.into()))?;
    make_folders(share, &dir, owner)?;
    share
        .create_file(&format!("{dir}/meta"), false, owner)?
        .write_all(&text)
        .map_err(|e| S3Error::io(&e))?;
    Ok(id)
}

fn read(share: &Share, id: &str) -> Result<Upload, S3Error> {
    let mut text = String::new();
    share
        .open_file(&format!("{}/meta", folder(id)?))
        .map_err(|_| no_upload())?
        .take(64 * 1024)
        .read_to_string(&mut text)
        .map_err(|e| S3Error::io(&e))?;
    let mut u: Upload = serde_json::from_str(&text).map_err(|_| no_upload())?;
    id.clone_into(&mut u.id);
    Ok(u)
}

/// The upload `id` of `user` for `key`.
///
/// # Errors
/// If there is none.
pub fn find(share: &Share, id: &str, user: &str, key: &str) -> Result<Upload, S3Error> {
    read(share, id).and_then(|u| {
        if u.user == user && u.key == key {
            Ok(u)
        } else {
            Err(no_upload())
        }
    })
}

/// The uploads of `user` under way, by key.
#[must_use]
pub fn all(share: &Share, user: &str) -> Vec<Upload> {
    let mut found: Vec<Upload> = share
        .plain_names(WORK)
        .unwrap_or_default()
        .iter()
        .filter_map(|(n, _)| read(share, n.strip_prefix("u-")?).ok())
        .filter(|u| u.user == user)
        .collect();
    found.sort_by(|a, b| (&a.key, &a.id).cmp(&(&b.key, &b.id)));
    found
}

fn part_path(id: &str, number: u32) -> Result<String, S3Error> {
    Ok(format!("{}/p-{number:05}", folder(id)?))
}

/// Gives a finished work file its place among the parts (a part sent again replaces the first).
///
/// # Errors
/// If the upload ended meanwhile.
pub fn add_part(share: &Share, work: &str, id: &str, number: u32) -> Result<Stat, S3Error> {
    let path = part_path(id, number)?;
    share.move_to(work, &path, true).map_err(|e| match e {
        FileError::NotFound(_) => no_upload(),
        e => e.into(),
    })?;
    Ok(share.stat(&path)?)
}

/// The parts that arrived, by number.
///
/// # Errors
/// If they cannot be read.
pub fn parts(share: &Share, id: &str) -> Result<Vec<(u32, Stat)>, S3Error> {
    let dir = folder(id)?;
    let mut found: Vec<(u32, Stat)> = share
        .plain_names(&dir)?
        .into_iter()
        .filter_map(|(n, _)| {
            let number = n.strip_prefix("p-")?.parse().ok()?;
            Some((number, share.stat(&format!("{dir}/{n}")).ok()?))
        })
        .collect();
    found.sort_by_key(|(n, _)| *n);
    Ok(found)
}

/// Gives an upload up.
///
/// # Errors
/// If its files cannot be deleted.
pub fn abort(share: &Share, id: &str) -> Result<(), S3Error> {
    share.delete(&folder(id)?)?;
    let _ = share.remove_empty_dir(WORK);
    Ok(())
}

/// The parts a client asks to put together, from the document it sends: their numbers and ETags.
///
/// # Errors
/// If it is not such a document, or the parts are not in order.
pub fn parse_parts(text: &str) -> Result<Vec<(u32, String)>, S3Error> {
    let mut out: Vec<(u32, String)> = Vec::new();
    let (mut number, mut tag) = (None, None);
    super::xml::read(text, &mut |path, text| {
        match path {
            [_, "Part", "PartNumber"] => number = text.trim().parse::<u32>().ok(),
            [_, "Part", "ETag"] => tag = Some(text.trim().trim_matches('"').to_owned()),
            [_, "Part"] => {
                let n = number.take().ok_or("a part without its number")?;
                out.push((n, tag.take().ok_or("a part without its ETag")?));
                if out.len() > MAX_PART as usize {
                    return Err("too many parts".to_owned());
                }
            }
            _ => {}
        }
        Ok(())
    })
    .map_err(|e| S3Error::malformed_xml(&e))?;
    if out.is_empty() {
        return Err(S3Error::malformed_xml("no part is named"));
    }
    if out.windows(2).any(|w| w[0].0 >= w[1].0) {
        return Err(S3Error::new(
            StatusCode::BAD_REQUEST,
            "InvalidPartOrder",
            "the parts must be in the order of their numbers",
        ));
    }
    Ok(out)
}

/// Puts the parts together and gives the object its key.
///
/// # Errors
/// If a part is missing or is not the one named (the upload is then left as it was), or the disk refuses (the upload
/// is then given up).
pub fn complete(
    share: &Share,
    upload: &Upload,
    wanted: &[(u32, String)],
    owner: Owner,
    replace: bool,
) -> Result<Stat, S3Error> {
    let there = parts(share, &upload.id)?;
    for (number, tag) in wanted {
        let found = there
            .binary_search_by_key(number, |(n, _)| *n)
            .is_ok_and(|i| etag(&there[i].1) == *tag);
        if !found {
            return Err(S3Error::new(
                StatusCode::BAD_REQUEST,
                "InvalidPart",
                &format!("part {number} did not arrive, or its ETag is another one"),
            ));
        }
    }
    if !replace && share.exists_at(&upload.key) {
        return Err(S3Error::precondition());
    }
    // from here on it belongs to this request: another one finds no such upload
    let mine = format!("{WORK}/c-{}", upload.id);
    share
        .rename(&folder(&upload.id)?, &mine)
        .map_err(|_| no_upload())?;
    let result = (|| {
        let path = |n: u32| format!("{mine}/p-{n:05}");
        let whole = path(wanted[0].0);
        let mut file = share.open_write(&whole)?;
        file.seek(SeekFrom::End(0)).map_err(|e| S3Error::io(&e))?;
        for (n, _) in &wanted[1..] {
            let mut part = share.open_file(&path(*n))?;
            std::io::copy(&mut part, &mut file).map_err(|e| S3Error::io(&e))?;
            share.delete(&path(*n))?;
        }
        upload.about.dress(&file).map_err(|e| S3Error::io(&e))?;
        put_in_place(share, &whole, &upload.key, owner, &upload.about, replace)
    })();
    let _ = share.delete(&mine);
    let _ = share.remove_empty_dir(WORK);
    result
}

/// Deletes what was left in the work folder of a share since before `before` (seconds since 1970). Gives how many
/// things went.
pub fn sweep(share: &Share, before: i64) -> usize {
    let Ok(list) = share.list(WORK) else {
        return 0;
    };
    let gone = list
        .iter()
        .filter(|e| e.changed < before && share.delete(&format!("{WORK}/{}", e.name)).is_ok())
        .count();
    let _ = share.remove_empty_dir(WORK);
    gone
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::s3::objects::work_file;

    const ME: Owner = Owner { uid: None };

    fn send(share: &Share, id: &str, n: u32, text: &str) -> String {
        let (path, mut f) = work_file(share, ME).ok().unwrap();
        f.write_all(text.as_bytes()).unwrap();
        etag(&add_part(share, &path, id, n).ok().unwrap())
    }

    #[test]
    fn the_parts_become_one_file() {
        let dir = tempfile::tempdir().unwrap();
        let share = Share::open(dir.path().to_str().unwrap()).unwrap();
        let id = begin(&share, "x/big", "anna", ME, About::default()).ok().unwrap();
        // in any order, one sent twice, one that is not asked for at the end
        let c = send(&share, &id, 3, "ccc");
        let _ = send(&share, &id, 1, "old");
        let a = send(&share, &id, 1, "a");
        let _ = send(&share, &id, 7, "extra");
        assert!(find(&share, &id, "bob", "x/big").is_err());
        assert!(find(&share, &id, "anna", "other").is_err());
        let up = find(&share, &id, "anna", "x/big").ok().unwrap();
        assert_eq!(all(&share, "anna").len(), 1);
        let wrong = [(1, a.clone()), (2, c.clone())];
        assert_eq!(complete(&share, &up, &wrong, ME, true).unwrap_err().code, "InvalidPart");
        let right = [(1, a), (3, c)];
        let stat = complete(&share, &up, &right, ME, true).ok().unwrap();
        assert_eq!(stat.size, 4);
        assert_eq!(std::fs::read_to_string(dir.path().join("x/big")).unwrap(), "accc");
        assert!(find(&share, &id, "anna", "x/big").is_err());
        assert!(share.list(WORK).is_err(), "nothing is left behind");
    }

    #[test]
    fn what_was_left_for_long_goes() {
        let dir = tempfile::tempdir().unwrap();
        let share = Share::open(dir.path().to_str().unwrap()).unwrap();
        let id = begin(&share, "k", "anna", ME, About::default()).ok().unwrap();
        let now = feroxd_core::time::now();
        assert_eq!(sweep(&share, now - 60), 0);
        assert!(find(&share, &id, "anna", "k").is_ok());
        assert_eq!(sweep(&share, now + 60), 1);
        assert!(!dir.path().join(WORK).exists());
        assert_eq!(sweep(&share, now), 0);
    }

    #[test]
    fn the_list_of_the_parts_is_read() {
        let doc = |inner: &str| format!("<CompleteMultipartUpload xmlns=\"x\">{inner}</CompleteMultipartUpload>");
        let part = |n: u32| format!("<Part><ETag>&quot;e{n}&quot;</ETag><PartNumber>{n}</PartNumber></Part>");
        let got = parse_parts(&doc(&(part(1) + &part(2)))).ok().unwrap();
        assert_eq!(got, [(1, "e1".to_owned()), (2, "e2".to_owned())]);
        assert_eq!(parse_parts(&doc(&(part(2) + &part(1)))).unwrap_err().code, "InvalidPartOrder");
        assert!(parse_parts(&doc("")).is_err());
        assert!(parse_parts(&doc("<Part><PartNumber>1</PartNumber></Part>")).is_err());
        for id in ["", "../..", "zz", &"a".repeat(33)] {
            assert!(folder(id).is_err());
        }
    }
}
