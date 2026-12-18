# wow-forever

Docker packaging for [ForeverCore](https://github.com/Karrz1/ForeverCore), a server for the WoW Forever client:
one image (`bluerocky/forevercore`) with worldserver, bnetserver, the map extractors and an entrypoint that
configures, backs up and updates the server, plus a compose stack for a home server.

The operator guide (install, update, backup, rollback, client setup) is added as the stack is built.

License: GPL-2.0-or-later (see `LICENSE` and `NOTICE`).
