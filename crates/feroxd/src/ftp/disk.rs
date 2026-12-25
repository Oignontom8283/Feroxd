//! What one person reaches over FTP: a folder per share served by FTP that they may use, and what these hold, with the
//! same code as the file explorer (nothing outside the folder of a share, no symbolic link followed).
//!
//! The rights are looked up again for each command: a right taken away counts at once.

use std::fs::File;
use std::io::{Seek, SeekFrom};

use crate::api::Shared;
use crate::files::{Entry, FileError, Owner, Share};
use crate::shares::{RECYCLE_DIR, Right, ShareDef};

/// Why a command is not done: the code of FTP and what is said to the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal(pub u16, pub &'static str);

const NOT_FOUND: Refusal = Refusal(550, "Nothing there");
const READ_ONLY: Refusal = Refusal(550, "This share is read only for you");
const NOT_HERE: Refusal = Refusal(550, "Only the content of a share can be changed");

impl From<FileError> for Refusal {
    // the texts of FileError hold the paths of the machine: they are not repeated
    fn from(e: FileError) -> Self {
        match e {
            FileError::NotFound(_) => NOT_FOUND,
            FileError::Exists(_) => Self(550, "Something with this name is already there"),
            FileError::Invalid(_) => Self(550, "Not allowed"),
            FileError::Apart(_) => Self(550, "It cannot be moved there: copy it instead"),
            FileError::Failed(_) => Self(451, "The disk refused"),
        }
    }
}

/// A path as the client sees it, from `/`: names only, without `.` nor `..`.
pub type Names = Vec<String>;

/// The path `arg` means from the folder `cwd`. `..` goes up, never above `/`.
#[must_use]
pub fn resolve(cwd: &[String], arg: &str) -> Names {
    let mut names = if arg.starts_with('/') {
        Vec::new()
    } else {
        cwd.to_vec()
    };
    for part in arg.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                names.pop();
            }
            name => names.push(name.to_owned()),
        }
    }
    names
}

/// One thing of a listing, with what the person may do with it.
#[derive(Debug, Clone)]
pub struct Shown {
    pub entry: Entry,
    pub writable: bool,
    /// The folder of a share: it cannot be renamed or deleted.
    pub share: bool,
}

/// Where the bytes of an upload go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteAt {
    /// The whole file, from this place on (0: a new content).
    Offset(u64),
    /// After what the file holds.
    End,
}

/// A logged in person.
#[derive(Clone)]
pub struct Person {
    pub state: Shared,
    pub name: String,
}

struct Place {
    share: Share,
    def: ShareDef,
    inner: String,
    writable: bool,
}

impl Person {
    /// The shares served by FTP that this person may use.
    fn shares(&self) -> Vec<(ShareDef, Right)> {
        crate::api::shares_of_user(&self.state, &self.name)
            .into_iter()
            .filter(|(def, _)| def.served_by("ftp"))
            .collect()
    }

    /// May reach every recycle bin (holds every permission).
    fn all_bins(&self) -> bool {
        crate::permissions::allows(
            &self.state.permissions_of(&self.name),
            crate::permissions::ALL,
        )
    }

    fn owner(&self) -> Owner {
        Owner {
            uid: std::fs::read_to_string(&self.state.account_files.0)
                .ok()
                .and_then(|t| crate::files::uid_of(&t, &self.name)),
        }
    }

    /// The share a path is in, opened, and the path inside it; None for `/`.
    fn place(&self, path: &[String]) -> Result<Option<Place>, Refusal> {
        let Some((first, rest)) = path.split_first() else {
            return Ok(None);
        };
        let (def, right) = self
            .shares()
            .into_iter()
            .find(|(def, _)| def.name == *first)
            .ok_or(NOT_FOUND)?;
        let share = if self.all_bins() {
            Share::open(&def.path)
        } else {
            Share::open_as(&def.path, &self.name)
        }?;
        Ok(Some(Place {
            share,
            def,
            inner: rest.join("/"),
            writable: right == Right::Write,
        }))
    }

    /// The place of something to change: in a share where the person may write, not the share itself.
    fn change(&self, path: &[String]) -> Result<Place, Refusal> {
        let place = self.place(path)?.ok_or(NOT_HERE)?;
        if !place.writable {
            return Err(READ_ONLY);
        }
        if place.inner.is_empty() {
            return Err(NOT_HERE);
        }
        Ok(place)
    }

    /// What is at a path. Links and devices are as if they were not there.
    pub fn look(&self, path: &[String]) -> Result<Shown, Refusal> {
        let Some(place) = self.place(path)? else {
            return Ok(Shown {
                entry: folder("/", feroxd_core::time::now()),
                writable: false,
                share: true,
            });
        };
        let mut entry = place.share.entry(&place.inner)?;
        if entry.kind != "dir" && entry.kind != "file" {
            return Err(NOT_FOUND);
        }
        let share = place.inner.is_empty();
        if share {
            entry.name = place.def.name;
        }
        Ok(Shown {
            entry,
            writable: place.writable,
            share,
        })
    }

    /// Is this a folder the person can go in?
    pub fn is_folder(&self, path: &[String]) -> Result<(), Refusal> {
        if self.look(path)?.entry.kind == "dir" {
            Ok(())
        } else {
            Err(Refusal(550, "Not a folder"))
        }
    }

    /// What a folder holds.
    pub fn list(&self, path: &[String]) -> Result<Vec<Shown>, Refusal> {
        let Some(place) = self.place(path)? else {
            return Ok(self
                .shares()
                .into_iter()
                .map(|(def, right)| Shown {
                    entry: folder(
                        &def.name,
                        Share::open(&def.path)
                            .and_then(|s| s.entry(""))
                            .map_or(0, |e| e.modified),
                    ),
                    writable: right == Right::Write,
                    share: true,
                })
                .collect());
        };
        // the recycle bins are reached through the explorer
        let hide_bins = place.inner.is_empty() && !self.all_bins();
        Ok(place
            .share
            .list(&place.inner)?
            .into_iter()
            .filter(|e| !(hide_bins && e.name == RECYCLE_DIR))
            .filter(|e| e.kind == "dir" || e.kind == "file")
            .map(|entry| Shown {
                entry,
                writable: place.writable,
                share: false,
            })
            .collect())
    }

    /// Opens a file to send it from `offset`.
    pub fn read(&self, path: &[String], offset: u64) -> Result<File, Refusal> {
        let place = self.place(path)?.ok_or(Refusal(550, "Not a file"))?;
        let mut file = place.share.open_file(&place.inner)?;
        if offset > 0 {
            let size = file.metadata().map_or(0, |m| m.len());
            if offset > size {
                return Err(Refusal(554, "The file is shorter than that"));
            }
            file.seek(SeekFrom::Start(offset))
                .map_err(|_| Refusal(451, "The disk refused"))?;
        }
        Ok(file)
    }

    /// Opens a file to receive it.
    pub fn write(&self, path: &[String], at: WriteAt) -> Result<File, Refusal> {
        let place = self.change(path)?;
        let there = match place.share.entry(&place.inner) {
            Ok(e) if e.kind == "file" => true,
            Ok(_) => return Err(Refusal(550, "Something that is not a file is there")),
            Err(FileError::NotFound(_)) => false,
            Err(e) => return Err(e.into()),
        };
        let from = match at {
            WriteAt::Offset(0) => {
                return Ok(place.share.create_file(&place.inner, there, self.owner())?);
            }
            WriteAt::End if !there => {
                return Ok(place.share.create_file(&place.inner, false, self.owner())?);
            }
            WriteAt::End => SeekFrom::End(0),
            WriteAt::Offset(n) => SeekFrom::Start(n),
        };
        let mut file = place.share.open_write(&place.inner)?;
        if let WriteAt::Offset(n) = at
            && n > file.metadata().map_or(0, |m| m.len())
        {
            return Err(Refusal(554, "The file is shorter than that"));
        }
        file.seek(from)
            .map_err(|_| Refusal(451, "The disk refused"))?;
        Ok(file)
    }

    /// Makes a folder.
    pub fn make_dir(&self, path: &[String]) -> Result<(), Refusal> {
        let place = self.change(path)?;
        Ok(place.share.make_dir(&place.inner, self.owner())?)
    }

    /// Deletes a file: into the recycle bin when the share has one.
    pub fn delete_file(&self, path: &[String]) -> Result<(), Refusal> {
        let place = self.change(path)?;
        if place.share.entry(&place.inner)?.kind != "file" {
            return Err(Refusal(550, "Not a file"));
        }
        let in_bin = place.inner.starts_with(&format!("{RECYCLE_DIR}/"));
        if place.def.recycle && !in_bin {
            place.share.to_bin(&place.inner, &self.name, self.owner())?;
        } else {
            place.share.delete(&place.inner)?;
        }
        Ok(())
    }

    /// Deletes an empty folder (one that only holds what is not shown is empty for the client).
    pub fn delete_dir(&self, path: &[String]) -> Result<(), Refusal> {
        let place = self.change(path)?;
        if place.share.entry(&place.inner)?.kind != "dir" {
            return Err(Refusal(550, "Not a folder"));
        }
        if place
            .share
            .list(&place.inner)?
            .iter()
            .any(|e| e.kind == "dir" || e.kind == "file")
        {
            return Err(Refusal(550, "The folder is not empty"));
        }
        Ok(place.share.delete(&place.inner)?)
    }

    /// Can this be renamed?
    pub fn can_rename(&self, path: &[String]) -> Result<(), Refusal> {
        self.change(path)?;
        self.look(path).map(|_| ())
    }

    /// Renames or moves inside a share. A file replaces a file, nothing else is replaced.
    pub fn rename(&self, from: &[String], to: &[String]) -> Result<(), Refusal> {
        let (a, b) = (self.change(from)?, self.change(to)?);
        if a.def.name != b.def.name {
            return Err(Refusal(553, "Moving between two shares: copy, then delete"));
        }
        let here = a.share.entry(&a.inner)?.kind;
        let replace = here == "file" && a.share.entry(&b.inner).is_ok_and(|e| e.kind == "file");
        Ok(a.share.move_to(&a.inner, &b.inner, replace)?)
    }

    /// Gives a file the date it was last changed.
    pub fn set_modified(&self, path: &[String], when: i64) -> Result<(), Refusal> {
        let place = self.change(path)?;
        let file = place.share.open_write(&place.inner)?;
        crate::files::set_modified(&file, when).map_err(|_| Refusal(451, "The disk refused"))
    }
}

fn folder(name: &str, modified: i64) -> Entry {
    Entry {
        name: name.to_owned(),
        kind: "dir",
        size: 0,
        modified,
        changed: modified,
    }
}
