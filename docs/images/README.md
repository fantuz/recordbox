# Screenshots on the project page

Every picture comes from recordbox's own `--screenshot` mode on Linux (Mesa llvmpipe software rendering under Xvfb), with the synthetic demo loops that recordbox writes for screenshots. No real music, library or personal path appears. The PNG files are cropped from the full window and compressed losslessly with oxipng.

| File | View | Build | Settings |
| --- | --- | --- | --- |
| `recordbox-performance.png` | PERFORMANCE, two decks, hot cues A–D on deck 1 | Development build between 0.11.13 and 0.11.14 | `PREPDECK_SHOT_VIEW=perfh`, after a `hotcue` run on the same profile |
| `export-prepare.png` | EXPORT with hot cues A–D | Same | `PREPDECK_SHOT_VIEW=hotcue` |
| `controller-midi.png` | MIDI setting with the Template menu open | Same | `PREPDECK_SHOT_VIEW=perfh PREPDECK_SHOT_MIDI=template` |
| `usb-export.png` | Sync Manager for a synthetic USB device | Same | `PREPDECK_SHOT_VIEW=devicesync` |
| `track-suggestion.png` | Track Suggestion beside the collection | Same | `PREPDECK_SHOT_VIEW=sugwin` |
| `search-fields.png` | Field search `bpm:120-126 key:~8A -genre:breaks` | 0.9.17 | `PREPDECK_SHOT_VIEW=query` |
| `plan-mix-order.png` | Plan Mix Order preview | 0.9.17 | `PREPDECK_SHOT_VIEW=mixplan` |

All runs set `PREPDECK_SHOT_EXTRA=1` (twelve demo loops with ratings, colours and genres), `PREPDECK_MIDI=off` and a throwaway `PREPDECK_DATA` folder:

```sh
PREPDECK_DATA=/tmp/rb-shot PREPDECK_SHOT_EXTRA=1 PREPDECK_SHOT_VIEW=hotcue recordbox --screenshot export.png
PREPDECK_DATA=/tmp/rb-shot PREPDECK_SHOT_EXTRA=1 PREPDECK_SHOT_VIEW=perfh recordbox --screenshot performance.png
```

The second run reuses the first run's profile, so deck 1 opens with the hot cues the first run set. The demo loops are shorter than a minute, so the second deck stays empty: the screenshot modes that fill other decks only load tracks longer than 60 seconds.
