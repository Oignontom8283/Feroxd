#!/usr/bin/env python3
"""Checks a running Feroxd from the outside: every page's data can be read, nothing can without a login, and a few
harmless changes are made and taken back.

    FEROXD_PASSWORD=... tools/e2e/smoke.py https://nas.local [--user admin] [--code 123456] [--insecure]

Exit code 0 when everything passed. Only the standard library is needed. The changes: a device and a scheduled task
named `e2e-smoke`, removed again, and an S3 key, revoked again. Nothing else of the machine is touched: no firewall,
VPN, disk, share or account.
"""

import argparse
import http.cookiejar
import json
import os
import ssl
import sys
import urllib.error
import urllib.request

READS = [
    "health", "me", "permissions", "summary", "metrics", "operations", "tasks", "journal", "journal/info", "me/shares",
    "me/keys", "me/s3-keys", "me/tasks", "samba", "sftp", "rsync", "services", "accounts", "share-links", "backups",
    "schedule", "certs", "updates", "network/devices", "firewall", "vpn", "ups", "time", "time/zones", "snmp", "iscsi",
    "terminal/ssh-keys",
]
STATIC = ["/", "/app.js", "/i18n.js", "/style.css", "/terminal.html"]


def main():
    args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    args.add_argument("url")
    args.add_argument("--user", default="")
    args.add_argument("--code", default="", help="one-time code, for an account that has one")
    args.add_argument("--insecure", action="store_true", help="accept a certificate that cannot be checked")
    opts = args.parse_args()
    password = os.environ.get("FEROXD_PASSWORD")
    if not password:
        sys.exit("set FEROXD_PASSWORD")

    context = ssl.create_default_context()
    if opts.insecure:
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE
    base = opts.url.rstrip("/")

    def client():
        return urllib.request.build_opener(urllib.request.HTTPSHandler(context=context), urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()))

    def call(opener, method, path, body=None):
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(base + path, data=data, method=method, headers={"content-type": "application/json"} if data else {})
        try:
            with opener.open(request, timeout=60) as answer:
                return answer.status, answer.read()
        except urllib.error.HTTPError as e:
            return e.code, e.read()

    failed = []

    def check(name, ok, detail=""):
        print(("ok    " if ok else "FAIL  ") + name + ("" if ok else f"  {detail}"))
        if not ok:
            failed.append(name)

    stranger, me = client(), client()
    for path in STATIC:
        status, _ = call(stranger, "GET", path)
        check(f"page {path}", status == 200, status)
    for path in ["summary", "me/shares", "firewall", "network/devices", "iscsi"]:
        status, _ = call(stranger, "GET", f"/api/{path}")
        check(f"refused without a login: {path}", status == 401, status)

    status, body = call(me, "POST", "/api/login", {"username": opts.user, "password": password, "code": opts.code})
    check("login", status == 200, f"{status} {body[:200]!r}")
    if status != 200:
        return 1

    for path in READS:
        status, body = call(me, "GET", f"/api/{path}")
        check(f"read {path}", status == 200, f"{status} {body[:200]!r}")

    status, body = call(me, "POST", "/api/network/devices", {"name": "e2e-smoke", "ip": "192.0.2.77", "mac": "", "tags": []})
    check("add a device", status == 200, f"{status} {body[:200]!r}")
    _, body = call(me, "GET", "/api/network/devices")
    made = [d["id"] for d in json.loads(body).get("devices", []) if d.get("title") == "e2e-smoke"]
    check("the device is listed", len(made) == 1, made)
    for device in made:
        status, _ = call(me, "DELETE", f"/api/network/devices/{device}")
        check("forget the device", status == 200, status)

    task = {"name": "e2e-smoke", "action": "cleanup-links", "older_than": 3650, "every": "mon", "at": "03:30", "enabled": False}
    status, body = call(me, "POST", "/api/schedule", task)
    check("add a scheduled task", status == 200, f"{status} {body[:200]!r}")
    status, _ = call(me, "DELETE", "/api/schedule/e2e-smoke")
    check("remove the scheduled task", status == 200, status)

    status, body = call(me, "POST", "/api/me/s3-keys", {"label": "e2e-smoke"})
    check("make an S3 key", status == 200, f"{status} {body[:200]!r}")
    if status == 200:
        key = json.loads(body)["id"]
        status, _ = call(me, "DELETE", f"/api/me/s3-keys/{key}")
        check("revoke the S3 key", status == 200, status)

    status, _ = call(me, "POST", "/api/logout", {})
    check("logout", status == 200, status)
    status, _ = call(me, "GET", "/api/summary")
    check("the session is closed", status == 401, status)

    print(f"{len(failed)} failed" if failed else "all passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
