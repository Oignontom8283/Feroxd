# Third-party material

The program and its interface are under the MIT licence (see `LICENSE`). Some material made by others is included:

| What | Where | Licence |
|---|---|---|
| File and folder icons of the file explorer: Material Icon Theme, by Material Extensions (folders painted yellow, unused icons left out) | `crates/feroxd/ui/icons/` (made by `tools/icons/update.py`) | MIT, text in `crates/feroxd/ui/icons/LICENSE-material.txt` |

The Rust libraries Feroxd is built with are listed in `Cargo.lock`, each with its own licence.

HTTPS uses [OpenSSL](https://www.openssl.org/) (Apache License 2.0): the one of the system, or a copy inside the program
when it is built with OpenSSL built in.
