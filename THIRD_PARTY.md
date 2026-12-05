# Third-party notices

Zeroth itself is licensed under the [Apache License 2.0](LICENSE), copyright
2026 BlackCat. This page lists the third-party works that are redistributed
with it, each under its own license. Nothing here is fetched at runtime.

## Fonts

All fonts below are licensed under the [SIL Open Font License 1.1][ofl]; the
full text ships beside each one.

| Font | Copyright | License text | Used by |
| --- | --- | --- | --- |
| Fraunces | The Fraunces Project Authors | `assets/fonts/Fraunces-OFL.txt` | the website |
| JetBrains Mono | The JetBrains Mono Project Authors | `assets/fonts/JetBrainsMono-OFL.txt` | the website |
| Silkscreen | The Silkscreen Project Authors | `assets/fonts/Silkscreen-OFL.txt` | the website |

Assets derived from the MIT-licensed
[`@yldm-tech/ai-logo`][ai-logo] set (itself a fork of
[lobe-icons][lobe-icons]) are the provider tiles under `assets/brands/`, which
`scripts/brand-logos.sh` re-renders from the published SVG set.

## Bundled skills

`prompts/skills/frontend-design/` is redistributed under the Apache License
2.0; its full text travels with it as `prompts/skills/frontend-design/LICENSE.txt`.
The other skills under `prompts/skills/` are Zeroth's own.

## Crates

The Rust dependencies and their licenses are those recorded in `Cargo.lock`;
none are vendored into this repository.

[ofl]: https://openfontlicense.org
[ai-logo]: https://www.npmjs.com/package/@yldm-tech/ai-logo-static-svg
[lobe-icons]: https://github.com/lobehub/lobe-icons
