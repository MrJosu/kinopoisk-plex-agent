# Kinopoisk for Plex

**English** · [Русский](README.md)

A metadata provider for Plex Media Server that uses Kinopoisk data: titles, plots, genres, cast, posters and backgrounds for movies and TV series, in Russian.

It is for people who have their own library and want to tidy it up: so that "Brat" gets a poster, a year and a cast, and "Likvidatsiya" gets seasons and episodes. The program does not download or share anything. It only answers Plex's question "what movie is this?".

It works with Plex Media Server 1.43 and newer, which can connect external metadata providers by address (Custom Metadata Provider). The provider is a small container that runs next to Plex.

![Overview](docs/overview.png)

## What it does

- Movies (`/movie`) and TV series (`/tv`).
- On the card: title and original title, year, release date (the premiere in Russia), genres, countries, age rating, a plot with a line of ratings, cast with photos, directors, posters and backgrounds.
- For series: seasons, episode titles and dates, where Kinopoisk has them.
- Finds a movie by the number in the folder name (`Title (year) kp-123456`), and without a number, by title and year.
- Keeps Kinopoisk answers on disk: scanning the library again spends no requests.
- Crops photos of actors to the face, so the whole head fits into the Plex circle.
- With a free TMDB key (optional): bigger photos of actors, a background and a poster where Kinopoisk has none, and a card for a new release that Kinopoisk does not have yet. Without the key everything works on Kinopoisk alone. [More](#photos-backgrounds-and-the-fallback-source-tmdb).
- A web page for the owner: an overview («Обзор») with a «Требует внимания» ("needs attention") list, a list of substitutes («Подмены»; what was taken from somewhere other than Kinopoisk, and for which title), a check tool («Проверка»; "what the provider will find and which card Plex will get"), a journal («Журнал») of everything Plex asked, and settings («Настройки»).

The web page itself is in Russian: in this text its labels are given in Russian with the translation in brackets.

![Check](docs/check.png)

## Installation

You need a Kinopoisk key (free, [how to get it](#api-key-and-the-request-limit)), but you can also enter it after the start, on the web page.

### Docker Compose

Download [`docker-compose.yml`](docker-compose.yml), if you like, put your key into `KP_API_KEY` (you can leave it empty and enter the key on the web page: «Настройки → Ключ Кинопоиска» (Settings → Kinopoisk key)) and run:

```
docker compose up -d
```

The page opens at `http://<server address>:8485/`. The data lives in a named volume `kp-data`, so the very first command works on any Linux without fiddling with permissions.

### Unraid

The template is [`unraid/kinopoisk-plex-agent.xml`](unraid/kinopoisk-plex-agent.xml). Put it in the folder of user templates for Docker on the Unraid flash drive (`/boot/config/plugins/dockerMan/templates-user`) and add the container from the template list: Docker → Add Container → the `kinopoisk-plex-agent` template. Or find it in Community Applications, when it gets there.

By default the data goes to the `appdata` share, subfolder `kinopoisk-plex-agent`. The container runs as user 99:100, as is usual on Unraid. The optional variables (`KP_UI_USER`, `KP_UI_PASSWORD`, `KP_ALLOWED_HOSTS`, `KP_TMDB_KEY`) are in the template's advanced settings (Show more settings).

### Windows

Download `kinopoisk-plex-agent-windows.zip` from the [releases](https://github.com/MrJosu/kinopoisk-plex-agent/releases) page, unpack everything into one folder and double-click `start.cmd`. Running the program needs no administrator rights (they are needed only if you install Docker Desktop, or when you allow other devices through the firewall, see below).

The `setup.ps1` script asks:

1. whether to run in Docker or with the ready-made `kinopoisk-plex-agent.exe`; if Docker is not installed, it offers to install Docker Desktop through `winget` (only after your "yes"; then you need to reboot and run the script again). The choice is remembered and offered as the default next time; if you switch the mode while the data of the previous one is still there, the script says so before it starts;
2. the Kinopoisk key (the input is hidden; you can skip it and enter the key on the web page, the script will not ask again). The key is saved to `%LOCALAPPDATA%\KinopoiskPlexAgent\agent.env`, and only your user can read the file; in Docker mode it is also written to `.env` next to `docker-compose.yml`, so that `docker compose pull` and `docker compose up -d` do not recreate the container with an empty key;
3. after the start it waits for the service to answer and opens the page.

When you run the exe, the data is in `%LOCALAPPDATA%\KinopoiskPlexAgent`. You can run the script again: nothing is overwritten, and a service that is already running is not started a second time. With the ready-made file the service works while its window is open; after the computer reboots, run `start.cmd` again. In Docker mode the container is set to `restart: unless-stopped` and comes back together with Docker.

**What Windows will say about the archive.** The archive and the `.exe` are not digitally signed, so Windows SmartScreen will warn you: «Система Windows защитила ваш компьютер» ("Windows protected your PC"). To go on, click «Подробнее» ("More info") and «Выполнить в любом случае» ("Run anyway"); an antivirus may ask for permission too. What you can check yourself: the source code and the build workflow are public (the `.github/workflows` folder in this repository), and the description of each release carries the SHA-256 checksum of the archive: compare it with the output of `Get-FileHash kinopoisk-plex-agent-windows.zip -Algorithm SHA256` in PowerShell (letter case does not matter when comparing: PowerShell prints upper case, the release description lower case). `start.cmd` starts PowerShell with `-ExecutionPolicy Bypass` for this one launch only and changes no system setting.

**Firewall.** The first time you run the ready-made file, Windows asks about network access wherever Plex runs. If Plex is on the same computer, you can simply close the prompt or decline. If Plex is on another device, allow private networks, otherwise Plex cannot reach it; an administrator is needed only for that permission.

**Without the script.** If you start `kinopoisk-plex-agent.exe` directly, its data (settings, journal, cache) ends up in the `\config` folder on the current drive (for example `C:\config`), not in `%LOCALAPPDATA%\KinopoiskPlexAgent`. To keep the data where described above, start it with `start.cmd`.

## Connecting to Plex

The same four steps are on the web page, in «Настройки → Подключение к Plex» (Settings → Connection to Plex), where each address can be copied with one button.

![Settings: cards and connection to Plex](docs/settings.png)

1. In Plex open Settings → Metadata Agents and click "Add Provider".
2. Paste the address for movies `http://<address>:8485/movie`, then add the address for series the same way: `http://<address>:8485/tv`. `<address>` is the address of the computer where the provider runs, as Plex sees it. If Plex itself runs in a container, use the server's address on the network, not `localhost`: inside a container `localhost` is the container itself.
3. Click "Add Agent" and build two agents: "Kinopoisk — movies" and "Kinopoisk — series". Name them «Кинопоиск — фильмы» and «Кинопоиск — сериалы» if you like (the names are yours to choose). Choose ours as the primary provider in each, and add "Plex Local Media" as the second one.
4. In the library settings (Advanced → Agent) choose the right agent and refresh the metadata.

## API key and the request limit

The data comes from [Kinopoisk API Unofficial](https://kinopoiskapiunofficial.tech/). Every new user gets a free key there for **500 requests a day**. Register on the site, copy the key and paste it on the web page («Настройки → Ключ Кинопоиска», Settings → Kinopoisk key), into `docker-compose.yml` or into the Windows script.

How requests are spent:

- a movie takes 3 requests on the first scan, and a series usually takes 3 as well (4 if its first episode has no date), when the name carries the Kinopoisk number; a title without a background takes 1 more for a still («Кадр вместо фона») if TMDB has no background either;
- if there is no number and the provider searches by title, 1–2 more requests are added for a movie and up to 3 for a series (the search and, if it did not settle the matter, the list of the best-known titles with that name; for a Latin title that looks like transliteration there are more: one per spelling variant);
- a repeated scan takes none: the answers are in the cache;
- how long things are kept: the card and the dates — 7 days for a fresh title and 30 days for one released more than 4 months ago; the cast — 30 and 180 days; seasons — 2 days for an airing series and 90 days for a finished one; the answer "no such id" and search results — 7 days;
- the setting «Точная дата выхода» ("Exact release date"; «Настройки → Карточки в Plex», Settings → Cards in Plex): if you turn it off, a movie needs two requests instead of three, but the card keeps only the year.

A free key is enough for roughly 100–160 titles a day: about 160 when the names carry Kinopoisk numbers, and about 100 when the provider has to search by title (the search adds 1–2 requests to a movie and up to 3 to a series). A big library simply stretches over several days: when the daily limit is used up, Plex gets the stored copies, and the provider asks Kinopoisk at most once a minute until the limit comes back. Titles that did not get through that day are not asked again by Plex on its own: the next day run a library scan in Plex again ("Scan Library Files") and the provider will pick up the rest.

Need more requests a day? The author of the service asks to write to him: the contacts are [on his site](https://kinopoiskapiunofficial.tech/).

## Special thanks

> ### To the author of Kinopoisk API Unofficial
>
> This whole project stands on one thing: the data that [Kinopoisk API Unofficial](https://kinopoiskapiunofficial.tech/) gives away for free. Without it there would be no cards, no posters and no provider.
>
> The service is free and lives on donations. If the provider is useful to you, **please support the author of the service**: the ways to do it are on [his site](https://kinopoiskapiunofficial.tech/). If you need more than 500 requests a day, write to him there as well.

The data belongs to Kinopoisk. The project is not affiliated with Kinopoisk or Plex.

When a TMDB key is set, part of the data comes from [TMDB](https://www.themoviedb.org/): photos of people, backgrounds and posters that Kinopoisk lacks, and cards of new releases. This product uses the TMDB API but is not endorsed or certified by TMDB.

Face detection: SeetaFace Engine (BSD 2-Clause) through the rustface library. The license text is in `assets/LICENSE-SeetaFace.txt`.

## How to name folders so that everything is found

It works most reliably when the name has the movie's number on Kinopoisk:

```
Брат (1997) kp-41519.mkv
Брат 2 (2000) kp-41520.mkv
Title (year) kp-123456        <- a series folder
```

The number is the one from the address of the Kinopoisk page (`kinopoisk.ru/film/41519/`). It is accepted both in a file name and in a folder name (for a series, in the series folder name). The spellings `kp-123456`, `kp_123456`, `kp123456` and `kinopoisk 123456` all work, case does not matter.

Without a number the provider searches by title and year: "Ликвидация (2007)" or "Место встречи изменить нельзя (1979)" are usually found on their own. What is not found, or is found with an error, lands in the «Требует внимания» ("needs attention") list on the web page; then add the number to the name.

The number is also needed where title and year are ambiguous. "Бригада (2002)" is not found by name: Kinopoisk has two series with that title and year, and the provider does not guess, it honestly says "not found". With the number it is found at once:

```
Бригада (2002) kp-77039        <- a series folder
```

### Episodes of a series

The provider does not name or look up single episodes: Plex itself reads the episode numbers, from the file name. Plex understands `S01E01`, `1x01` and the date of an episode. So a series is laid out like this:

```
Место встречи изменить нельзя (1979) kp-77202/Season 01/Место встречи изменить нельзя - S01E01.mkv
```

If the file names only say "01 серия из 24" ("episode 01 of 24"), Plex reads the number wrongly or cannot read it at all. The provider notices such names and says so: the «Требует внимания» ("needs attention") list on the web page gets a row about file names, and the «Проверка» ("Check") page adds a note to the path of the file. The hint only warns: the answer Plex gets does not change.

### Together with Kladarr

Kladarr is another project of the same author. It names library folders with the Kinopoisk number, exactly like this: `Title (year) kp-123456`. So the provider recognizes such folders by the number, without searching by title. <!-- ссылка на Kladarr -->

## The web page

First login: user `admin`, password `admin`. The page asks you at the top to change them; do it in «Настройки → Вход» (Settings → Login). The password must be at least 8 characters and not `admin`. You can also set the user and the password with the variables `KP_UI_USER` and `KP_UI_PASSWORD`.

**Forgot the password?** Create an empty file named `reset-login` in the data folder and the login goes back to `admin` / `admin`. Where the data folder is:

- Docker Compose (volume `kp-data`): `docker exec kinopoisk-plex-agent touch /config/reset-login`;
- Unraid: the folder mapped to `/config` (by default `appdata/kinopoisk-plex-agent` on your server): create the file `reset-login` in it;
- Windows, ready-made file: `%LOCALAPPDATA%\KinopoiskPlexAgent`.

If the login and password are set by the variables `KP_UI_USER` and `KP_UI_PASSWORD`, the file does not help: the login stays what the variables say. Change the variables and recreate the container.

The addresses for Plex (`/movie`, `/tv`, `/img`) and `/healthz` stay open: Plex cannot log in. Close them at the network level, not with a password (see the VPS section). Matching requests from a foreign web page are refused: `/movie` and `/tv` do not answer a request with an `Origin` header (a browser sends it, for example, with an ordinary `POST`; Plex does not send it). A plain load by link carries no `Origin`, so `/img` and `/healthz` are not covered by this check.

The page answers only on "own" addresses: an IP address, `localhost`, a name without a dot (for example `nas`), home names ending in `.local`, `.lan`, `.home`, `.internal`, `.home.arpa`, and the names from `KP_ALLOWED_HOSTS`. This way a foreign web page in your browser cannot reach your provider by a DNS trick.

## Why a separate container and not a plugin

The old Plex "bundle" plugins are going away: Plex has announced that it is dropping them. The new way, Custom Metadata Provider, is an ordinary HTTP service whose address is written into Plex. That is why the provider is a separate program and not a file in a plugin folder. It works on any system with Docker and does not depend on Plex updates (Plex Media Server 1.43 or newer is required).

## Can I run it on a VPS

You can, but carefully.

- Put the web page for yourself behind a reverse proxy (nginx, Caddy, Traefik) with HTTPS and open it by name, for example `kp.example.org`. This name must be listed in `KP_ALLOWED_HOSTS`, otherwise the page refuses: it answers only on home addresses and the names from the list. The check of the name does not touch the addresses for Plex.
- Plex must reach the `/movie` and `/tv` addresses, and they are open by design (Plex cannot log in). Do not expose port 8485 to the internet unprotected: close it with a firewall (allow only the address of your Plex) or set up a VPN between Plex and the VPS.
- Ports published by Docker bypass `ufw`: a `ufw deny 8485` rule will not stop the container. Bind the port to the local address behind the reverse proxy (in `docker-compose.yml`: `"127.0.0.1:8485:8485"` instead of `"8485:8485"`), or use the hosting provider's firewall.
- Set `KP_UI_USER` and `KP_UI_PASSWORD` before the first start. The name check lets any IP address through, so the default login (`admin` / `admin`) would face the internet open to everyone.
- If you set `KP_PUBLIC_URL` (needed only for the `KP_PERSON_PHOTOS=own` mode), its host counts as allowed.

## Settings (variables)

On the web page you can set the key and the card settings (ratings line, titles of foreign films: Russian / Original, photos of people, photos from TMDB, exact date); what is saved on the page takes precedence over the variables. The login is different: if `KP_UI_USER` and `KP_UI_PASSWORD` are set, they decide the login, it cannot be changed on the page, and the `reset-login` file will not bring back `admin` / `admin`.

| Variable | Default | What for |
|---|---|---|
| `KP_API_KEY` | — | the Kinopoisk key |
| `KP_API_KEY_FILE` | — | path to a file with the key (instead of `KP_API_KEY`) |
| `KP_DATA` | `/config` | data folder: settings, journal, cache |
| `KP_PORT` | `8485` | port |
| `KP_UI_USER`, `KP_UI_PASSWORD` | — | user and password of the web page (set both) instead of `admin` / `admin` |
| `KP_ALLOWED_HOSTS` | — | comma-separated names the page may be opened by, besides home addresses |
| `KP_PUBLIC_URL` | — | public address of the provider (`https://kp.example.org`); needed for `KP_PERSON_PHOTOS=own` |
| `KP_EXACT_DATES` | on | `0`: do not ask for exact release dates, one request less per movie |
| `KP_SUMMARY_RATINGS` | on | `0`: do not add the ratings line to the start of the plot |
| `KP_FOREIGN_TITLES` | Russian | `original`: titles of foreign films are Original (on the page: "Titles of foreign films": Russian / Original) |
| `KP_PERSON_PHOTOS` | `proxy` | photos of people: `proxy` (larger face, through an image service), `full` (whole portrait with side margins, same service), `own` (from the provider's address), `original` (as on Kinopoisk) |
| `KP_IMAGE_PROXY` | `wsrv.nl` | template of the image service address (`https://…{url}…`) |
| `KP_TMDB_KEY` | — | optional: a TMDB key — photos of actors, missing backgrounds and posters, cards of new releases ([more](#photos-backgrounds-and-the-fallback-source-tmdb)) |
| `KP_TMDB_KEY_FILE` | — | path to a file with the TMDB key (instead of `KP_TMDB_KEY`) |
| `KP_BASE_URL` | `https://kinopoiskapiunofficial.tech` | address of the API (usually no need to change) |
| `TZ` | UTC | time zone for the time in the journal (for example `Europe/Moscow`) |

## Photos, backgrounds and the fallback source (TMDB)

Everything in this section is on by default and can be switched off on the page: «Настройки → Карточки в Plex» ("Settings → Cards in Plex"). A TMDB key is needed only for the items that name it.

### Cropping photos to the face

Plex shows an actor as a circle cut from the middle of the picture, and with a tight portrait the circle does not hold the whole face. So the provider finds the face on the photo itself and asks the wsrv.nl image service to cut a square around it. This is done only in the «Лицо крупнее» ("larger face") mode (`KP_PERSON_PHOTOS=proxy`, no custom `KP_IMAGE_PROXY`) and only for the first 30 actors; directors and the rest of the crew stay as they were. What is found is remembered for half a year in the `faces` folder. The card waits for photos of people (together with TMDB) no longer than 5 seconds, so on the first refresh some photos may stay as before; they catch up on the next one. It can be switched off on the web page: «Настройки → Карточки в Plex → Обрезка по лицу» (Settings → Cards in Plex → Crop to the face).

### Photos of people from TMDB

Kinopoisk gives only tight, small portraits. TMDB has bigger and more loosely framed photos for many actors: the provider can take them from there, and where TMDB has no photo, it still takes the one from Kinopoisk. This is optional: without a TMDB key everything works as before.

- The key is free: sign up at [themoviedb.org](https://www.themoviedb.org/), open Settings → API and copy the API Key. Put it into `KP_TMDB_KEY` (or into a file, with its path in `KP_TMDB_KEY_FILE`) and recreate the container.
- On the web page: «Настройки → Карточки в Plex → Фото из TMDB, где они есть» (Settings → Cards in Plex → Photos from TMDB where available). With a key it is on by default; without a key the switch is unavailable.
- A person is looked up in the cast and crew of the movie or series on TMDB (by the IMDb number from the Kinopoisk card and by name), and whoever is not there, through Wikidata (by the person's Kinopoisk number). The answers are remembered in the `tmdb` folder: a found photo for half a year, "no photo" for a month.
- The card waits for TMDB no longer than 4 seconds. If TMDB is too slow, Plex gets the Kinopoisk photos, the lookup finishes on its own, and the next metadata refresh brings the TMDB photos.
- TMDB is not reachable from Russia: then the photos simply come from Kinopoisk, and after a failed attempt TMDB and Wikidata are not asked for 5 minutes, so that cards do not wait for them. If TMDB does not accept the key, the overview on the web page shows a warning.

### Backgrounds and posters

The card's background is taken in this order: the Kinopoisk cover image; if there is none, the TMDB backdrop (needs a TMDB key); if there is none either, the first Kinopoisk still. For titles without a poster Kinopoisk serves a tiny placeholder: with a TMDB key the provider checks the poster once (and remembers the answer for a month) and replaces a placeholder with the TMDB poster when TMDB has one. If the Kinopoisk card has no poster address yet, as happens with premieres, the provider looks at the usual poster address; this needs no TMDB key. When you pick pictures by hand in Plex, the TMDB poster and backdrop are offered after the Kinopoisk ones. The web page has two switches: «Фоны и обложки из TMDB» (Backgrounds and posters from TMDB) and «Кадр вместо фона» (A still instead of a background). A still costs one Kinopoisk request per card without a background (the answer is cached and not spent again).

### Substitutes

The «Обзор» (Overview) page has a block «Подмены» (Substitutes) under «Требует внимания» ("needs attention"): which parts of cards did not come from the Kinopoisk card itself — the whole card from TMDB, the poster from TMDB, the background from TMDB or a Kinopoisk still instead of a background, actor photos from TMDB (how many of how many). A summary line is on top, the titles are behind the «Показать список» (Show the list) button; the same short note goes into the journal entry of the card. The list is updated every time Plex refreshes a card and is kept in the data folder (`substitutes.json`); «Очистить кэш» (Clear cache) does not touch it. Cropping a photo to the face does not count as a substitute.

### Cards from TMDB for new releases

The Kinopoisk API the provider uses lags behind premieres: a fresh movie or series may already sit in your folder with a `kp-…` number while Kinopoisk still answers "no such number" and finds nothing by title. Then, if a TMDB key is set, the provider builds the card from TMDB: title, overview, year and date, genres, countries, age rating, runtime, poster and background, cast and crew with photos, and for series the seasons and episodes. The title from the folder must equal the Russian or original title on TMDB, and the year must differ by at most one. Kinopoisk always wins: if it knows the title, TMDB is not asked. In a manual search ("Fix Match") the TMDB candidates come after the Kinopoisk ones. It can be switched off on the web page: «Карточки из TMDB для новинок» (Cards from TMDB for new releases).

**Important.** A TMDB card gets its own key (`tmdb-…`), and Plex keeps asking for that key. When the title appears on Kinopoisk, Plex will not move to the Kinopoisk card on its own: open the item in Plex and use "Fix Match" (or "Unmatch" and "Match" again). Such titles are listed on the web page under «Требует внимания» ("needs attention"): «Карточка из TMDB: на Кинопоиске записи пока нет» (a card from TMDB: no entry on Kinopoisk yet).

## How to update

Docker Compose:

```
docker compose pull
docker compose up -d
```

Unraid: Docker → the container icon → Force Update. Windows with the ready-made file: download the new archive and replace `kinopoisk-plex-agent.exe`; the settings in `%LOCALAPPDATA%\KinopoiskPlexAgent` stay as they are. What has changed is in [CHANGELOG.md](CHANGELOG.md) (in Russian).

## Where the data lives and how to make a backup

In the data folder (`/config` in the container): `settings.json` (settings, the key and the password hash), `journal.jsonl` (the journal), `attention.json` (the «Требует внимания» list), `cache/` (Kinopoisk answers), `tmdb/` (TMDB answers about photos of people, when a TMDB key is set), `faces/` (faces found on photos), `substitutes.json` (the «Подмены» list).

Backup: stop the container (`docker compose stop`) and copy the folder. For a Docker volume (compose names it `kp-data`), a temporary container takes the volumes from `kinopoisk-plex-agent` and writes an archive next to you:

```
docker run --rm --volumes-from kinopoisk-plex-agent -v "$PWD":/backup debian:bookworm-slim tar czf /backup/kp-data.tar.gz -C /config .
docker compose start
```

If the installation was made by `setup.ps1` in Docker mode, the compose file lives in `%LOCALAPPDATA%\KinopoiskPlexAgent`: run `docker compose …` in that folder, or use `docker stop kinopoisk-plex-agent` and `docker start kinopoisk-plex-agent`.

Restore (the container `kinopoisk-plex-agent` must exist, preferably stopped):

```
docker run --rm --volumes-from kinopoisk-plex-agent -v "$PWD":/backup debian:bookworm-slim tar xzf /backup/kp-data.tar.gz -C /config
docker compose start
```

You can skip the cache: it fills up again, but it costs requests. `settings.json` holds your key, so do not post the copy anywhere.

## How to uninstall

- **Docker Compose:** `docker compose down` in the folder with `docker-compose.yml` removes the container; the data (settings, journal, cache) stays in the volume. To erase it too: `docker volume rm kp-data`.
- **Unraid:** remove the container (Docker → the container icon → Remove) and the data folder `appdata/kinopoisk-plex-agent`.
- **Windows:** close the service window, delete the folder you unpacked the archive into and the folder `%LOCALAPPDATA%\KinopoiskPlexAgent`. If you ran it in Docker: `docker rm -f kinopoisk-plex-agent`, and the data in the volume is erased with `docker volume rm kp-data`.
- **In Plex:** first switch the libraries to another agent (Advanced → Agent), and only then remove the provider in Settings → Metadata Agents. Otherwise the library is left with an agent that no longer exists.

## If something goes wrong

- **The page answers 403 with "opened by the name…" (the message is in Russian):** you opened it by a name that is not on the allowed list. Put that name into `KP_ALLOWED_HOSTS` (comma-separated) and recreate the container.
- **The container restarts in a loop, the log says «Не удалось создать папку…» ("Could not create the folder…"):** the data folder is not writable for user 99:100. Grant the rights or use a Docker volume instead of a folder.
- **Plex in a container does not find the provider:** the address must be the server's address on the network, not `localhost` or `127.0.0.1`: for a container that is the container itself.
- **A movie or series "not found":** add the Kinopoisk number to the folder name (`Title (year) kp-123456`) so the provider does not have to guess by title. This matters most when the title and year have look-alikes, like "Бригада (2002)".
- **The series is not in Plex at all:** Plex could not read the file names, and the provider never learns about them. Check the name on the «Проверка» ("Check") page and rename it to the form "Title - S01E01" (see "Episodes of a series").
- **All episodes merged into one:** the names look like "01 серия из 24" ("episode 01 of 24"), and Plex cannot tell the episodes apart. The same cure: rename to "Title - S01E01" and rescan the library.

## What not to expect

- Descriptions of single episodes are almost never there: Kinopoisk rarely has them, so episodes usually get a title and a date, and a plot only where one exists.
- A free key gives 500 requests a day. A big library takes several days, and what is left has to be picked up by scanning again in Plex.
- The provider does not download, rename or move files. It only suggests data to Plex.
- The ready-made files are a `linux/amd64` image and an `.exe` for Windows. Other systems and ARM are not built yet.
- The data is what Kinopoisk has: if it has a mistake, the card will have it too.
- Kinopoisk photos of actors are tight portraits: the provider centres the face in the circle, but it cannot add what is not in the frame. With a TMDB key well-known actors get much better photos; the rest keep the Kinopoisk ones.
- Not every title gets a background and a poster: if neither Kinopoisk nor TMDB has the picture, there is nowhere to take it from.

## License

[MIT](LICENSE), © 2026 MrJosu.

The Inter font on the web page is distributed under the SIL Open Font License 1.1: the license text lies next to the fonts, in [`src/page/fonts/OFL-Inter.txt`](src/page/fonts/OFL-Inter.txt).
