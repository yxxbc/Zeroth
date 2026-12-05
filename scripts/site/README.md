# Website previews

The landing page is `index.html`; its CSS and JS live in `assets/web/`. The
product previews are recorded from the real TUI with VHS, driving the offline
demo backend. Regenerate them after a UI change that the page shows:

```bash
cargo build --release
scripts/site/previews.sh
```

`previews.sh` needs `vhs` and `ffmpeg` (`brew install vhs ffmpeg`) and Menlo;
it writes into a throwaway `.vhs/` under the repo and cleans it up. The tapes
are `files.tape` (Write → Edit → Bash → receipt, the hero video) and
`permission.tape` (manual mode's approval prompt, one still frame in the
control section).

Two things are deliberate:

- `ZEROTH_IMAGES=0` and a `spinner.json` with `line` keep the recording free of
  kitty-graphics placeholders and braille the recording font may not draw.
- The footer says `dummy_model_name`. The previews are the **offline demo**, so
  every caption that shows them says so. Do not relabel them as a live model.
- The installer's pixel-art banner is a kitty-graphics image, and VHS's
  terminal falls back to a text banner. Keep the real `--preview` screenshot in
  `assets/web/shots/`; do not replace it with an install recording.

`assets/web/shots/` and `assets/web/video/` feed `README.md` and the preview
tapes, not the site: `stage.sh` ships the files the page actually loads
(`index.html`, `assets/web/*.js|css`, `assets/brands/`, the fonts, one banner)
and drops the rest, along with any `.DS_Store`. The `?v=` token on every asset
URL is the content hash `stage.sh` writes, not a number to bump by hand.
