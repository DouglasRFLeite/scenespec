# Fonts

Bundled into the binary (`include_bytes!` in `src/text.rs`), so rendering never
needs the network or system fonts. Licences are in `licenses/`.

| File | Family in specs | Source | Licence |
|---|---|---|---|
| `Outfit-Variable.ttf` | `Outfit` (wght 100–900) | google/fonts `ofl/outfit` | SIL OFL 1.1 |
| `InstrumentSerif-Regular.ttf`, `-Italic.ttf` | `Instrument Serif` | google/fonts `ofl/instrumentserif` | SIL OFL 1.1 |
| `JetBrainsMono-Variable.ttf` | `JetBrains Mono` (wght 100–800) | google/fonts `ofl/jetbrainsmono` | SIL OFL 1.1 |
| `Inter-Variable.ttf` | `Inter` (wght 100–900), and the first fallback | google/fonts `ofl/inter` | SIL OFL 1.1 |
| `DejaVuSans.ttf`, `-Bold.ttf` | `DejaVu Sans`, the last fallback (✓, arrows, symbols) | Debian `fonts-dejavu-core` | Bitstream Vera / public domain |

These are the families the Remotion templates load through `@remotion/google-fonts`,
so text measures and wraps the same way.
