`vibe-flags.png` is an atlas of the original Oryva Electron 1.8.19
`public/vibe-flags` artwork (Apple emoji, Emojipedia Apple 419 set used by
`react-apple-emojis`: https://em-content.zobj.net/source/apple/419/).

Ten columns in `vibe_language::Language` index order. Slot 0 is `more.png`
(Globe with Meridians), 1 RU, 2 US, 3 empty (no vocals), 4–86 use the
country codes in `VibeLanguagePicker`. Each 72 px cell contains the original
PNG resized to 68 px with Lanczos, with a transparent 2 px gutter on all
sides. The picker and the selected-language button share this image.

The Vibe toolbar and character SVGs (`vibe-settings`, `vibe-reset`, `paw`,
`lightning`, `sparkles-2`) are static renders of `@mingcute/react` 1.4.1
at 24 px, using the Electron icon choices. See `MINGCUTE-LICENSE.txt`.
