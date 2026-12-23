# team-hub landing page

The first page a visitor of an open team-hub instance sees: what team-hub is, the two ways to
use it (hosted at teamhub.pl, or on one's own server) and how to start each, what makes it
different, where to get the desktop app, and what it does not do yet, with the way to the
sign-in. English at `/`, Polish at `/pl/`.

It is not a site of its own. The server serves this folder (`crates/hub-server/src/landing.rs`):

- It shows while anybody may register (`TEAM_HUB_REGISTRATION`, or the switch in Settings →
  Limits, without a restart). A private instance opens on its sign-in: it has nobody to tell
  about team-hub. `TEAM_HUB_LANDING=on` on the server shows the page always, `off` never. An
  instance nobody has set up yet shows its setup form instead.
- `/` is this page for somebody who is not signed in, and the application for somebody
  who is.
- `/pl/` is the Polish page, for anyone, signed in or not. While the page does not show, it is an
  address of the application like any other.
- **Create an account**, in the header and among the first actions, leads to `/register` of the
  instance that shows the page, and is there only while anybody may register. The button under
  "Hosted at teamhub.pl" is always there and leads to `https://www.teamhub.pl/register`, since
  that column is about teamhub.pl on whichever instance it is read.
- **Run your own** leads to the chapter with the commands. **Sign in** leads to `/login`, which
  is the application's sign-in form; **Get the desktop app** leads to the desktop chapter, its
  download part, and from there to the releases on GitHub.
- `TEAM_HUB_LANDING_DIR` says where this folder is (`landing`, and `/app/landing` in the image).

Hand-written HTML, one stylesheet and one small script. There is no build step, no
framework and no dependency: what is in this folder is what is served. The page makes no
request to any other host (no analytics, no trackers, no fonts or scripts from elsewhere),
and it reads fully with JavaScript off.

```
index.html                  the English page
pl/index.html               the Polish page
robots.txt
landing-assets/site.css     the only stylesheet, shared by both pages
landing-assets/site.js      the lightbox for screenshots and the copy buttons; an enhancement only
landing-assets/img/         screenshots: WebP, most in a 1600 px and an 800 px width; en-* for
                            the English page, pl-* for the Polish one
landing-assets/fonts/       Newsreader (headings), two subsets, with its licence (OFL.txt)
landing-assets/og-*-2.png   link-preview images, 1200 x 630
landing-assets/favicon.*    the tracker's own mark
tools/                      two optional scripts, see "Checking it"; nothing here is served
```

The folder with the files is called `landing-assets` and not `assets` because the pages
live at the same address as the application, whose own files are under `/assets`.

## Previewing it

The pages alone, without a server:

```bash
python3 -m http.server 8198
```

in this folder, then <http://localhost:8198/> and <http://localhost:8198/pl/>. That is the page
of an instance with registration open; the sign-in and sign-up links lead nowhere there, and the
response headers are not the server's.

As it is served: start team-hub from the top of the repository (`TEAM_HUB_LANDING=on cargo run -p
hub-server`, with the interface built), set it up and open it signed out.

## How it is served

By the team-hub server, from this folder; the image copies the two pages, `robots.txt`
and `landing-assets/` to `/app/landing`. What the server does:

- while registration is closed, it leaves out every part of a page between
  `<!-- if registration -->` and `<!-- end registration -->`, the marks included; while it is
  open, only the marks. It looks that up for each request, so the switch in Settings → Limits
  works at once (a kept copy of `/pl/` follows within five minutes, and an old link to
  `/register` leads to a page that says registration is closed). The server only takes parts
  out, so a file as it lies is whole: write the page so that it reads well without them too. A
  mark without its end changes nothing, not even when another part follows;
- a Content-Security-Policy on both pages that allows only this origin (`default-src
  'none'`, then `'self'` for images, style, script and fonts);
- `Cache-Control`: `no-store` for `/`, because what is there depends on who asks; five
  minutes for `/pl/`, which anybody may keep because it depends on the instance alone (while
  the page does not show, the application answers there with `no-cache`); a year and
  `immutable` for `landing-assets/img/`, `landing-assets/fonts/` and for `site.css` /
  `site.js` when they are asked for with `?v=`; an hour for the other files;
- `/pl` → `/pl/`;
- `robots.txt` and `landing-assets/` are there while the page does not show, too: they say
  nothing of the instance, and a page opened before registration was closed still needs its
  files. With `TEAM_HUB_LANDING=off` they are not;
- a file that `landing-assets/` does not have is a 404; any other address is the
  application's. The application's page there is sent with `Cache-Control: no-cache`, checked
  with the server on each load so that no browser runs the version from before a deploy, and its
  built files under `/assets/` with a year and `immutable`, since Vite names them by their
  content; a built file that is not there is a 404, not the page (TEAM-112).

Because of that policy the pages must not contain inline `<script>`, inline `<style>` or
`style="…"` attributes. `tools/verify.js` fails when one appears.

### When something changes

- **`site.css` or `site.js`**: raise the number in `?v=N` in `index.html` and
  `pl/index.html`. Browsers keep the old file for a year otherwise.
- **A screenshot**: give the new file a new name. Files under `landing-assets/img/` are
  cached for a year under their name.
- **Pages**: nothing to do.

### The site's address

What the pages load and link to within the instance is relative, except the sign-in (`/login`),
so they work on any domain. In the head, search engines and link previews want whole addresses,
and those are of `https://www.teamhub.pl/` on every instance, since the page is about TeamHub and
not about the instance that shows it, and a copy names the original:

1. `<link rel="canonical">` in both pages (`https://www.teamhub.pl/` and `…/pl/`);
2. the three `<link rel="alternate" hreflang>` lines in both pages;
3. `og:url`, `og:image` and `twitter:image` in both pages.

The links of the hosted column (`#two-ways`: `/register`, `/terms` and `/privacy`, in Polish
`/pl/terms` and `/pl/privacy`) name that address as well. A visitor's browser loads nothing from
there. When the address changes, change `SITE` in `tools/verify.js` too.

## Where the copy lives

In the two HTML files, nowhere else. They have the same structure, section for section
and figure for figure, so a change in one is easy to find in the other. Change both.

The source of every claim is the repository's own documentation: `README.md` at the top,
`apps/desktop/README.md` and `apps/desktop/RELEASE_NOTES.md`, `docs/architecture.md`,
`docs/self-hosting.md`, `docs/agent-runs.md`, `docs/runners.md`, `docs/cloud-runner.md`,
`docs/e2e-jobs.md`, `docs/schedule.md` and the modules' READMEs. The page says nothing they do not say. When
those change, this page should follow, in particular:

- **"Two ways to use it"** (`#two-ways`) has the same rows in the same order in both columns; a
  row added to one is added to the other, and its number changes in `site.css` (`.way`) and
  `tools/verify.js`. The column of one's own server follows "Running it" in the top README and
  `docs/self-hosting.md`, the runners' rows `docs/runners.md`, "Who can run what". What the hosted column says of the place
  of the data, the daily copies, the notice before a change and the price is a promise of
  whoever runs teamhub.pl and stands in no code: ask them before changing it. It names no limit
  in figures, since the administrator changes those in Settings.
- **"Not yet"** (`#not-yet`) mirrors "What it does not do yet" and "Known gaps" in the
  top README. The same admissions are repeated next to the feature they concern (the
  indented notes with a rule on their left): keep the two in step.
- **"Run your own"** (`#run`) has the commands of "In a container" in the top README and of
  "Install" in `docs/self-hosting.md`, word for word: change them together. The number after
  `version=` is a published version of the server; raise it with a release. An older one still
  works, since its files stay under its tag.
- **"Download"** (`#download`) follows `apps/desktop/RELEASE_NOTES.md`: what the first
  start downloads and how big it is, Node.js and npm, unsigned builds, and the table of the
  release's files. The file names carry the version, so the table, its caption and the
  sentences that name the current version change with every release. The button points at
  `/releases/latest` and stays as it is.
- **"How it is built"** (`#built`): the sign-in row repeats `docs/architecture.md`,
  "Sign-in and safety", and `docs/runners.md` on what a runner is handed, and nothing more.
  The page does not say what the server needs "nothing" of: say what is there (one binary, SQLite in one file, runners for work in
  code) instead.
- **The licence** is MIT (`LICENSE` at the top of the repository): named in "How it is
  built" and in the footer.
- **Captures that are not the real thing say so in their caption**: in the desktop thread
  and its push preview a scripted stand-in for the model wrote the agent's lines and the
  commit (the app's core and the server are real); the test session and the exploration were
  posted by a script that plays the runner, and the shop explored is a page made for it; a small
  server stands in for GitHub behind the pull request.

Polish: the words are the interface's own (`zadanie`, `tablica`, `backlog`, `baza wiedzy`,
`wydanie`, `oś czasu`, `przebieg` for a test run, `uruchomienie testów` for a test job,
`sesja` and `nagranie` for what a run opens as, `zlecenie` for an agent run, `propozycja`,
`wątek`, `drzewo robocze`, `runner` and `wspólny runner`, `harmonogram` and, for a
scheduled task, `czynność`, because `zadanie` is taken by issues). Single-letter words (`w`, `z`, `i`, `a`, `o`,
`u`) are followed by `&nbsp;` so that they never end a line; keep that when editing.

The headline and the kicker also appear in the link-preview images; after changing them,
raise the number in the images' names and run `tools/og-image.js`.

## Adding a screenshot

Screenshots are real captures of the running product, cropped to the part that matters.
Nothing is mocked up.

**Each page shows its own language, interface and data.** The English page uses only
`en-*` files, captured from an instance set up with the English example data; the Polish
page only `pl-*` files, from one with the Polish data. A capture in the other language is
never used with a caption that explains it: when a state cannot be captured in a language,
the figure is left out of that page. `tools/verify.js` fails when a page references a
screenshot without its prefix or when the two pages share one.

To get the two instances: start the server twice with a data directory each, and set each
up with `POST /api/setup` `{ "name", "email", "password", "demo": true, "demoLanguage":
"en" | "pl" }` (the same projects, keys and statuses in either language). Capture with
the browser in the matching language (`locale: 'en-US'` / `'pl-PL'` in Playwright; for
Polish also start the browser with `LANG=pl_PL.UTF-8`, or a date field shows a US date).
For the English instance set the schedule's time zone to something other than the
default Europe/Warsaw first (`PUT /api/admin/schedule`). The desktop app's interface runs
in a browser against its real core (`apps/desktop/README.md`, "Checking it without a model
or a window") and has its own language switch.

The example data has no runners, runs or explorations: a script posts them with an API token, as
a runner would (`docs/agent-runs.md`, `docs/e2e-jobs.md`). The page of a pull request and the
jobs of a shared runner ask GitHub: `crates/hub-server/tests/common/github.rs` shows what a
stand-in answers, and `TEAM_HUB_ALLOWED_PRIVATE_HOSTS=127.0.0.1` lets the server reach it.

1. Capture at 2x. Crop to the panel you are showing (a full window is illegible once it
   is scaled to the column), then write two widths:

   ```bash
   cwebp -q 82 -crop 490 486 2364 648 -resize 1600 0 shot.png -o landing-assets/img/en-name-1600.webp
   ```

   ```bash
   cwebp -q 82 -crop 490 486 2364 648 -resize 800 0 shot.png -o landing-assets/img/en-name-800.webp
   ```

   (`-crop x y width height`, in pixels of the capture. A capture narrower than 1600 px
   keeps its own width in the larger file.) A picture that replaces another takes its name with
   the next number (`en-issue-2-1600.webp`), and the old files go. The hero's name also stands in
   `tools/verify.js` and `tools/og-image.js`.

2. Copy a `<figure class="shot">` block from the page and change the file names, `width`
   and `height` (of the larger file; they prevent layout shift), `sizes` (copy from a
   figure in the same position) and the `alt` text, which should say what the screenshot
   shows to someone who cannot see it. Keep `loading="lazy"` and `decoding="async"` for
   anything below the first screen.

3. Light and dark: when the same view exists in both, wrap the `<img>` in `<picture>`
   with a `<source media="(prefers-color-scheme: dark)">`, and put the dark file in
   `data-dark` on the link so that the lightbox opens the right one (the hero is the
   example). When only a light capture exists, give the `<img>` `class="light-only"`: the
   stylesheet dims it a little on a dark page. The hero has two more sources, for
   phones: one column of the board instead of the whole of it, which would be too small
   to read (`en-board-2-phone.webp`, `en-board-2-phone-dark.webp`). When the files of one `<picture>` differ in shape, each
   `<source>` carries its own `width` and `height`.

   Two more classes: `shot small` for a dialog captured at twice its size, so that it is
   not stretched to the column, and a `<div class="stack">` around two figures that belong
   to one claim.

4. Captions are numbered by the stylesheet ("Fig. 3", "Rys. 3"); do not number by hand.
   The lightbox picks up every `.shot a.frame` by itself.

5. Do it in both pages, with a capture in each page's language (`en-name-…`, `pl-name-…`)
   of the same state, and write the alt text and the caption for what that capture shows.

6. Crop the application's own sidebar out: capture the view or the panel, not the window.
   The sidebar lists the modules of the build the capture was made with, and an older
   capture then contradicts the text beside it.

7. `tools/verify.js` knows how many figures each chapter has (`FIGURES` at its top): change
   the number there with the page.

## Checking it

`tools/verify.js` opens both pages in a real browser (Playwright) and checks: no console
errors, no failed request, no request that leaves the host, no CSP violation, no inline
style or script, `lang`, the addresses of teamhub.pl in the head (canonical, `hreflang`,
previews; the files they name are asked for at the address under test), every internal link,
anchor, image and `srcset` file, image dimensions and alt text, heading order, the eleven
chapters and their numbers, the two columns of "Two ways to use it" (the same rows, level with
each other, and a button of the same weight), a caption on every figure, the figures each chapter
is expected to have, the download block (the release's files, all of one version;
`/releases/latest`; what the first start needs), the licence, the lightbox from the keyboard
(opens, arrows, Escape, focus returns), tab order, 360 / 500 / 768 / 1024 / 1280 / 1600 px in
light and dark for horizontal overflow, for sections of the header on more than one line and for
pictures whose declared size does not match the file shown, the page with JavaScript off, the way
to the sign-in, the first two actions (one while registration is closed, which it asks the
server), that both languages have the same chapters, figures and anchors, and that each page
references only screenshots of its own language.

```bash
node tools/verify.js http://127.0.0.1:8080/
```

against a team-hub server that has been set up and shows the page, opened signed out: that is the
page as it is served, policy included. Run it twice: with registration open, and with it closed
and `TEAM_HUB_LANDING=on`.

`tools/og-image.js` renders the two link-preview images from the page's own stylesheet
(serve the folder with `python3 -m http.server 8198` for it, not with the team-hub server,
whose policy forbids the card's inline style).

Both need `npm i playwright` somewhere Node can find it; neither is needed to serve or to
edit the page.

## Design notes

One idea carried through: the page is set like a specification sheet. Claims sit in a
narrow left column and the evidence (a real screenshot, a command, a table) sits to the
right of it. Headings are in Newsreader, text in the system's own sans-serif, labels and
code in its monospace. One accent colour, the application's indigo, for links and the
primary actions only. Light and dark follow `prefers-color-scheme`; there is no switch.

Two filled buttons stand side by side in the first screen, against the usual rule of one primary
action, and so do the two columns of the first chapter: hosted and self-hosted are offered as
equals. Neither gets a heavier button, a mark such as "recommended" or a larger share of the
width; what is common to both (signing in, the desktop app) stands below them, lighter.

Colours are the custom properties at the top of `site.css`. Text colours were checked
against their backgrounds for WCAG AA (4.5 : 1 or better, in both schemes); check again
when changing one.

Newsreader is licensed under the SIL Open Font License 1.1 (`landing-assets/fonts/OFL.txt`); the
two files are the `latin` and `latin-ext` subsets of the variable font as packaged by
Fontsource.
