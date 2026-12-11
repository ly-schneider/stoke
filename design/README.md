# Design reference

Approved design: Figma file `9bURVdtrjc5KzThDgHxRtE`, page "Stoke". The PNGs in `screens/` are exports at 1x of 1440 x 900 window frames. Match them.

| File | Figma node | Shows |
|---|---|---|
| `screens/00-grundlagen.png` | `13:694` | colours, type scale, controls |
| `screens/01-posteingang.png` | `7:435` | unified inbox, list, reader with privacy card |
| `screens/02-neue-nachricht.png` | `9:161` | compose modal over the inbox |
| `screens/03-kontakte.png` | `10:564` | contacts list and contact detail |
| `screens/04-einstellungen.png` | `11:657` | settings: built-in AI, Claude over MCP, activity |
| `screens/05-import-aus-spark.png` | `12:604` | first run: import from Spark |

Brand: `brand/flame.svg` (glyph), `brand/wordmark.svg` ("stoke" with the flame as the o), `brand/icon-kohle.svg` and `brand/icon-glut.svg` (app icon, two colourways).

## Tokens

Defined in `src/styles/tokens.css`. Use the variables, never raw hex values.

- Surfaces, darkest to lightest: `--bg-window` (behind everything), `--bg-pane` (panes), `--bg-raised` (cards, selected rows, inputs, buttons), `--bg-hover`, `--bg-active`. `--bg-inverse` is the paper white of the primary button.
- Text: `--ink-primary`, `--ink-secondary`, `--ink-tertiary` (meta, placeholders), `--ink-faint` (disabled only, too weak for text that matters), `--ink-inverse` (on paper or amber).
- `--ember` marks mail that needs you: the dot on important unread mail and on important contacts. A plain unread dot is `--ink-primary`.
- Status pills: `--status-ok` on `--status-ok-bg`, `--status-danger` on `--status-danger-bg`, `--status-important` on `--status-important-bg`.

## Type (Figtree only)

| Style | Size / line | Weight | Tracking | Used for |
|---|---|---|---|---|
| Display XL | 56 / 58 | 500 | -3% | first-run headline |
| Display L | 40 / 44 | 500 | -2.5% | contact name, big figures |
| Display M | 28 / 34 | 500 | -2% | pane titles, mail subject |
| Title | 20 / 26 | 500 | -1.5% | card titles, headings in mail |
| Heading | 15 / 20 | 600 | -0.5% | section headings |
| Body L | 15 / 24 | 400 | 0 | mail body, compose |
| Body | 14 / 20 | 400 (600 strong) | 0 | rows, settings |
| Small | 13 / 18 | 400 (500 strong) | 0 | sidebar, previews, buttons |
| Caption | 12 / 16 | 500 | 0 | meta, pills, timestamps |
| Micro | 11 / 14 | 600 | +2% | keyboard hints, monograms |

## Measures

- Window: padding 8, gap 8 between panes, background `--bg-window`. Panes: `--bg-pane`, radius 18. The sidebar has no pane background.
- Sidebar: 240 wide, padding 10 8 8 8. Traffic lights sit top left (the window uses an overlay title bar; leave 28 px and make the top strip draggable). "Neue Nachricht" is a 40 px paper-white pill with the shortcut letter N; search is a 36 px `--bg-raised` pill with a ⌘K hint. Nav rows 32 high, radius 10, icon 17, text Small; selected row `--bg-raised` with primary text in weight 500. Account header 32 high with caret, 20 px monogram tile (radius 6, `--bg-hover`) and Small strong name. Folder rows 28 high, text only, indented 44. Kontakte and Einstellungen sit at the bottom.
- List pane: 404 wide, padding 14 8 0 8. Title Display M with the count beside it in `--ink-tertiary`. Filter tabs are 30 px pills (selected: `--bg-raised`). Group labels ("Heute", "Gestern") in Caption. Row: padding 12, gap 12, radius 12, 36 px logo tile (radius 10) or round initials avatar; line 1 sender (Body, strong when unread) with the dot and the time; line 2 subject (Small); line 3 preview (Small, tertiary) with paperclip and account name. Every line is a single truncated line. Selected row `--bg-raised`.
- Reader: toolbar of 36 px round `--bg-raised` icon buttons, padding 14. Content padding 18 56 40 56, max text width about 650. Subject Display M, one-line summary in Body secondary, sender row with 40 px logo. Privacy card: `--bg-raised`, radius 16, padding 16, buttons on `--bg-hover`. Blocked images are `--bg-raised` tiles with an icon and "Bild blockiert".
- Buttons: 36 high, pill. Primary: paper white with `--ink-inverse` text. Secondary: `--bg-raised`. Ghost: no fill.
- Compose: modal 720 x 640, `--bg-raised`, radius 22, soft shadow (0 24 64, black 45%), over a scrim of `--bg-scrim` at 62%. Field rows 40 high with a 60 px label column in tertiary. Footer: format, attach, link, "Verbessern", then "Später senden" and the primary "Senden ⌘↵".
- Toggle: 36 x 22 pill, 16 px knob. On: paper white track, dark knob. Off: `--bg-active` track, tertiary knob.
- Icons: Phosphor, regular weight, `--ink-secondary` by default. Sizes 13 to 18.
