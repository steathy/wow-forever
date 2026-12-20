# wow-forever

Docker packaging for [ForeverCore](https://github.com/Karrz1/ForeverCore), a server for the WoW Forever client.
One image, `bluerocky/forevercore`, contains worldserver, bnetserver, the map extractors and an entrypoint that
configures the servers, backs up the databases before every update and gates logins until the world is ready.
`compose/` holds a stack for a home server.

Not affiliated with or endorsed by Blizzard Entertainment. You need your own WoW Forever client.

## What you need

- A Linux Docker host (built for Unraid 7 with Compose Manager), about 4 GB RAM for the stack, 10 GB disk.
- The WoW Forever client on a Windows PC (Battle.net; the build must be one the image accepts, see below).
- On each client PC, `trinity.actual.battle.net` must resolve to 127.0.0.1: a hosts-file line, or a DNS server you control (e.g. Pi-hole) for all PCs at once.

## Game data

Extract once from the client, and again only when an update says the data changed. Create the data folder first
(otherwise Docker creates it owned by root, and the extractor cannot write to it):

```sh
mkdir -p data
docker run --rm --user "$(id -u):$(id -g)" \
  -v "/path/to/World of Warcraft:/wow:ro" -v "$PWD/data:/data" bluerocky/forevercore:latest extract
```

The folder must hold `.build.info` and `_forever_`. Copy `data/` (dbc, gt, cameras, maps, vmaps, mmaps) to the
server's `APPDATA/data`. worldserver runs as 99:100 and must be able to read all of it: if in doubt, run
`chmod -R a+rX APPDATA/data` on the server. `GAME_DATA` in `.env` can point to another folder instead (e.g. a faster share).

## Certificates

The client logs in to `trinity.actual.battle.net` over TLS. Create your own CA, limited to `*.actual.battle.net`
(the script needs OpenSSL 3; `openssl version` shows yours):

```sh
scripts/gen-certs.sh ./pki
```

- `pki/forever.cert.pem` and `pki/forever.key.pem` go to `APPDATA/certs` (key mode 600, owned 99:100).
- `pki/ca/forever_root_ca.crt` is imported on every client PC (elevated PowerShell):
  `client\trust-ca.ps1 -CaCertificate forever_root_ca.crt -ExpectedSha256 <fingerprint>`. The fingerprint is the
  `CA SHA-256 fingerprint` line `gen-certs.sh` prints; the script refuses any other certificate, and any CA whose name
  constraint is not exactly "permitted: DNS actual.battle.net".
- Store `pki/ca/forever_root_ca.key` and the fingerprint offline (a password manager) and delete the key from disk.
- The server certificate is valid 395 days (the Mac client rejects longer ones). Renew it yearly: put the CA key back,
  run `scripts/gen-certs.sh ./pki` again, copy the two server files, restart bnetserver.

## Install (Unraid Compose Manager)

1. Create `APPDATA` (e.g. `/srv/forever`, or a folder on your appdata share) with `data/`, `certs/`, `logs/`, `backups/`, `overrides/`
   (or set `GAME_DATA` in `.env` to put `data/` elsewhere);
   `logs` and `backups` owned by 99:100.
2. Copy `compose/docker-compose.yml` there, and `compose/.env.example` as `.env`. Set the passwords
   (`openssl rand -hex 24`), `SERVER_ADDRESS` (the host's LAN address) and `TZ`. `MYSQL_ROOT_PASSWORD` is stored
   in the database volume on the first start and cannot be changed in `.env` afterwards (db-init would then fail
   to log in); `DB_PASSWORD` can be changed at any time.
3. Compose Manager: Add New Stack, name `Forever`, stack directory = `APPDATA`. Compose Up.
   Compose Manager runs the stack under its own project name: the stack name in lower case, with `-`, `.` and spaces turned into `_` (stack `Forever` → `forever`, `wow-forever` → `wow_forever`). Put `COMPOSE_PROJECT_NAME=<that name>` in `.env`, so the `docker compose` commands you run in `APPDATA` (rollback, restore) address the same containers.
4. The first start imports the world (several minutes). Login opens when worldserver is healthy.
5. Name resolution: on each client PC `trinity.actual.battle.net` must resolve to 127.0.0.1 (see "Starting the client"). The server needs nothing: compose gives bnetserver the name itself.
6. Account: `docker attach forever-worldserver`, then `bnetaccount create player@local <password>` (the name needs an
   `@`); detach with Ctrl+P, Ctrl+Q. Log in with `player@local`.
7. On each client PC: `client\check-server.ps1 -Server <SERVER_ADDRESS>` must print `All checks passed.`

## Starting the client

Client 1.60.1.71427 needs two things that `client\play.ps1` provides while the game runs. It contacts its login portal
only when the portal name resolves to the PC itself (127.0.0.1); a portal on a LAN address is never contacted, and the
login fails at once (BLZ51901016). So the script relays 127.0.0.1:1119 and 8081 (login and login REST) to the server;
the game reaches the world server directly. And the world server signs its handshake with the server's key, which the
client checks against a table of public keys it builds in memory when you press Log in; without the server's key there,
the game disconnects right after the realm is chosen (WOW51900319). So the script finds that table in the running game
and writes the server's public key (stock TrinityCore, region group 8) into it. It needs no administrator rights and
changes no game file.

1. Once per PC, make `trinity.actual.battle.net` resolve to 127.0.0.1: as administrator, add the line
   `127.0.0.1 trinity.actual.battle.net` to `C:\Windows\System32\drivers\etc\hosts` (or point a Pi-hole Local DNS record
   for that name at 127.0.0.1, for all PCs at once). Then `client\check-server.ps1 -Server <SERVER_ADDRESS>` must print
   `All checks passed.`
2. Check that it finds your client (nothing is started or written):
   `powershell -ExecutionPolicy Bypass -File client\play.ps1 -Client "<World of Warcraft folder>" -Server <SERVER_ADDRESS> -CheckOnly`
   It prints the game (`…\_forever_\Wow.exe`), `Portal: trinity.actual.battle.net -> 127.0.0.1`, the relay and the key.
3. Start the game with the same command without `-CheckOnly`, and log in; keep the script's window open while you play
   (it ends when the game closes). If the first login fails (WOW51900319: the key arrived too late), log in again without
   closing the game. Add `-Windowed` (and e.g. `-WindowSize 1600x900`) to play in a window; `-Fullscreen` goes back.

The script writes `WTF\ForeverLauncher.wtf` (a copy of your `Config.wtf` with the portal, and the display mode when
asked) and starts the game with it; your own `Config.wtf` is not changed. `-Attach` does the relay and the key for a
game that is already running.

Fallback: Karrz's launcher. From the latest release of
[Karrz-playerbots-wow-forever](https://github.com/Karrz1/Karrz-playerbots-wow-forever/releases/latest), unpack
`WoW-Forever-Friend-<version>.zip` into a folder of its own (not under `%TEMP%`: it refuses to run there) and start
`WoWForeverLauncher.exe`. On its **Server** tab, **Add...** the server: address `SERVER_ADDRESS`, portal
`trinity.actual.battle.net`, key and region group as offered. Press **PLAY** and allow its one prompt to point the
portal at 127.0.0.1 (it runs the same kind of relay and writes the key the same way). Do not run it and `play.ps1` at
the same time: both listen on 127.0.0.1:1119 and 8081.

### A launcher with a window (optional, build it yourself)

`client/launcher/` holds a small Windows program that does what `play.ps1` does, the login relay and the server key,
behind a window. It remembers the game folder, the server and the display mode, checks the setup (portal name, server
certificate) and offers to fix it, can stay in the tray and start with Windows. Playing needs no administrator
rights; only its two fixes (the hosts line, trusting your CA) ask for them, once each.

There are no ready-made binaries: build it from this repository.

1. Install the Visual Studio Build Tools with "Desktop development with C++", and Rust with
   [rustup](https://rustup.rs) (the default MSVC toolchain).
2. `powershell -ExecutionPolicy Bypass -File client\launcher\build.ps1` builds
   `client\launcher\target\x86_64-pc-windows-msvc\release\WoWForeverLauncher.exe` and prints its size. For Windows on
   ARM, add the Visual Studio component "MSVC ARM64 build tools" and run `rustup target add aarch64-pc-windows-msvc`;
   the script then also builds `target\aarch64-pc-windows-msvc\release\WoWForeverLauncher.exe`.
3. Copy the exe into a folder of its own (not Downloads: Windows looks for some DLLs beside a program first) and
   start it. **Detect** finds the game, or **Browse…** to the folder that holds `Wow.exe`. Enter your
   `SERVER_ADDRESS` as **Server**; the ports stay 1119 and 8081 unless you changed them.
4. The status line shows the first thing that is missing, with a button that fixes it. **Fix hosts…** backs the
   hosts file up to `hosts.wowforever.bak` beside it, then replaces every active line whose only host name is
   `trinity.actual.battle.net` (Karrz's included) with `127.0.0.1 trinity.actual.battle.net # wow-forever-launcher`,
   or adds that line.
   **Trust CA…** imports `forever_root_ca.crt` after the same checks as `client\trust-ca.ps1`: it asks for the file
   and for the SHA-256 fingerprint that `gen-certs.sh` printed.
5. **Play** starts the game and keeps the relay and the key running until the game closes. If the first login fails
   (WOW51900319: the key arrived too late), log in again without closing the game. If the game is already running,
   Play offers to attach to it instead.

Settings are saved in `%APPDATA%\WoWForeverLauncher\settings.ini`. A server with another key or region group than
the stock ones takes two more lines there: `public_key=<64 hex characters>` and `region_group=<1-12>`. Like
`play.ps1`, the launcher writes `WTF\ForeverLauncher.wtf` and never changes your `Config.wtf`.

The exe is not signed, and it writes the key into the running game's memory: antivirus software may warn about it,
as it may about Karrz's launcher. `play.ps1` and Karrz's launcher stay as alternatives. Run only one of the three at
a time: each listens on 127.0.0.1:1119 and 8081.

## Updating

`FOREVER_TAG=latest` follows new ForeverCore releases. When a new image is out (GitHub Releases of this repository),
click **Update Stack**. Before the new version touches the databases, worldserver writes
`backups/pre-update/pre-update-<old>-to-<new>-<time>.sql.gz` (all six databases). While the new worldserver starts,
the old bnetserver and backup containers can keep running until it is healthy: logging in may still work, but the
realm shows offline until the new version is up. No data is at risk meanwhile.

New client builds: the image accepts the builds of its release's `client-builds.txt`. For a build it does not know
yet, `CLIENT_BUILD=<build>` in `.env` lets it in (experimental: works only when nothing important changed).

## Backups and rollback

- Daily at `BACKUP_TIME`: `backups/daily/daily-<version>-<time>.sql.gz` (accounts, characters, bots), kept
  `BACKUP_KEEP_DAYS` days. Restorable only onto the same version. `docker exec forever-backup /opt/forever/entrypoint.sh backup-now`
  makes one immediately and prints its path; it exits 1 and writes nothing while worldserver is not ready, the first
  install has not finished or an upgrade is pending.
- Roll back an update:
  1. `docker compose stop worldserver bnetserver backup` (the database keeps running).
  2. `docker compose run --rm -e CONFIRM_RESTORE=yes worldserver restore /backups/pre-update/<archive>`
  3. Put the two printed lines (`FOREVER_TAG=…`, `CLIENT_BUILD=…`) into `.env`, then Update Stack.
  Characters created after the update are lost by a rollback. Only setting an older `FOREVER_TAG` is not a
  rollback: an image older than the deployed version refuses to start (exit 3) until its pre-update archive is
  restored.
- Lost database volume: set `FOREVER_TAG` in `.env` to the version in the newest daily archive's name
  (`daily-<version>-<time>.sql.gz`; `latest` may have moved on since), start that version fresh, then restore the
  archive onto it.

## Overrides

`APPDATA/overrides/worldserver.conf` and `bnetserver.conf` hold `Key = Value` lines loaded last. Keys the image manages
(ports, database, realm, bots on/off, log routing, `Updates.*`, `LoginREST.*`, certificates) are refused with exit
code 2 and the `.env` variable to use instead.

## Exit codes and messages

| Code | Meaning |
|---|---|
| 1 | An error (missing data, certificates, password, unreachable database, failed dump or update): the message names it. |
| 2 | An override sets an image-managed key. |
| 3 | The databases need a decision: the first install (or a restore) did not finish, the bot database has no seed record, an upgrade to another version is in progress, or the image is older than the deployed version. The message says what to do. Nothing is cleared automatically. |

## Publishing (maintainers)

- The first image of a new setup is built on a workstation with `scripts/build-local.sh`, scanned, reviewed, and only
  then pushed. `build-local.sh` gives the image its publishable name `bluerocky/forevercore:<version>` only after
  every test and the scan passed. CI publishes only when the repository variable `PUBLISH_ENABLED` is `true`.
- CI needs secrets `DOCKERHUB_USERNAME` and `DOCKERHUB_TOKEN` (write-scoped), and nothing else. Its scan uses the
  public, generic `scripts/scan-generic-patterns.txt`: CI images are built only from public inputs.
- Your private list (one regular expression per line naming your own host names, domains and paths) lives only on
  the publishing workstation, in `~/.config/wow-forever/private-patterns`. It is never committed and never given to
  CI; `scripts/build-local.sh` and `scripts/scan-image.sh` use it for local publishes.

## Credits

ForeverCore and TrinityCore (GPL-2.0-or-later); blairham's Docker setup for ForeverCore. See `NOTICE`.

## License

GPL-2.0-or-later, like ForeverCore and TrinityCore: see `LICENSE` and `NOTICE`.
