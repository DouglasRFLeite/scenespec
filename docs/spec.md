# SceneSpec v1 Reference

`scenespec` renders a PNG, looping GIF, contact sheet, or H.264 MP4 from a **SceneSpec v1** JSON file. Unknown keys are hard errors everywhere: a typo fails loudly in under 1 ms instead of silently rendering the wrong frame.

## Top-level object

```jsonc
{
  "version": 1,
  "width": 1080,
  "height": 1920,
  "fps": 30,
  "duration": 10.0,
  "title": "Optional label",
  "background": "#0a0b10",
  "baseDir": "/optional/dir/for/relative/paths",
  "safe": { "top": 230, "bottom": 400, "side": 110 },
  "audio": {
    "src": "audio.m4a",
    "sfxDir": "/optional/sfx/dir",
    "sfx": [{ "at": 1.2, "name": "pop", "volume": 0.35, "rate": 1.0 }],
    "loudnorm": true,
    "highpass": 80
  },
  "scenes": [{ "name": "intro", "from": 0, "to": 3.0 }],
  "coverAt": 1.0,
  "root": { /* node */ }
}
```

## Nodes

Every node is a `box` by default. Set `type` to `text`, `image`, `path`, `video`, `captions`, or `pattern` (a node with `text` or `spans` is automatically `text`). Sizes are CSS `content-box` unless `borderBox: true`.

| Group | Keys |
|---|---|
| Visibility | `show: [from, to)` (hidden nodes take no layout space), `when` (expression, shown while `!= 0`), `opacity` |
| Layout | `layout: "abs" \| "col" \| "row" \| "grid"`, `gap`, `rowGap`, `cols`, `align` / `justify` / `alignSelf` (`start`, `center`, `end`, `stretch`; `justify` also accepts `between`), `pad`, `margin` (number or `[t, r, b, l]`), `grow`, `abs: true` |
| Position & size | `x`, `y`, `xFrac`, `yFrac`, `right`, `bottom`, `hcenter`, `vcenter`, `w`, `h`, `wFrac`, `minW`, `minH`, `maxW`, `borderBox` |
| Paint | `fill` (CSS color, `{ type: "linear", angle, stops }`, or `{ type: "radial", cx, cy, rx, ry, stops }`), `radius` (number or `[tl, tr, br, bl]`), `border: { w, color }`, `shadow: [{ x, y, blur, spread, color, inset }]`, `clip` |
| Motion | `tx`, `ty`, `scale`, `sx`, `sy`, `rotate` (degrees), `blur` (px), `origin: [fx, fy]` (default `[0.5, 0.5]`) |
| Text | `text` or `spans: [{ text, font, weight, italic, size, color, letterSpacing, upper, when }]`, `font`, `weight`, `italic`, `size`, `color`, `lineHeight`, `letterSpacing`, `textAlign`, `valign`, `upper`, `nowrap`, `balance`, `textShadow`, `reveal` (character count), `caretDot: { size, color, gap }` |
| Image | `src` (PNG directly; JPEG/WebP via `ffmpeg`), `crop: { x, y, w, h }`, `fit: "fill" \| "cover"` |
| Video | `src`, `srcW`, `srcH`, `alpha` (VP9 alpha), `start`, `vs`, `vx`, `vy` |
| Path | `viewBox: [x, y, w, h]`, `shapes: [{ d \| circle: [cx, cy, r] \| rect: [x, y, w, h, r], fill, stroke, strokeWidth, cap, join, opacity }]` |
| Captions | `words` or `wordsSrc`, plus `captions: { y, h, maxW, font, weight, size, color, active, inactiveOpacity, activeScale, activeLift, gapX, lineHeight, shadow, bg, strip, maxWords, maxChars, gap, lead, hold, lastHold, activePad }` |
| Pattern | `pattern: { kind: "grid" \| "dots", cell, cellY, size, color, ox, oy }` |
| Preflight | `safe: false` excludes a node from safe-area checks |

## Expressions

Any animated numeric key accepts a number, `"t"` (seconds), or a JSON array op:

| Op | Meaning |
|---|---|
| `["sp", t0, damping=18, mass=0.7, stiffness=100]` | Closed-form spring from 0 to 1 starting at `t0` |
| `["lin", a, b, from=0, to=1]` | Clamped linear interpolation of `t` |
| `["linx", v, a, b, from, to]` | Clamped linear interpolation of expression `v` |
| `["win", a, b, f=0.45]` | Envelope: 0 -> 1 over `f` after `a`, 1 -> 0 over `f` before `b` |
| `["pulse", at]` | Click pulse: up over 0.08 s, down over 0.14 s |
| `["glide", [[t, v], ...], damping, mass]` | Multi-stop spring camera glide |
| `["keys", [[t, v], ...], ease]` | Keyframes (`linear`, `cubicOut`, `cubicIn`, `inOutCubic`) |
| `["ease", name, v]` | Apply easing curve to `v` in `[0, 1]` |
| `["at", time, expr]` | Evaluate `expr` at another time |
| `["if", cond, a, b]`, `["step", at]`, `["between", a, b]` | Conditionals |
| `add sub mul div min max neg abs sin cos floor round mod pow clamp ge gt lt le and or not` | Arithmetic and logic |

Colors accept CSS hex (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`), `rgb()`/`rgba()`, `transparent`, `white`, `black`, or `["if", c, a, b]`, `["mix", a, b, x]`, `["alpha", color, x]`.

## Bundled fonts

`Inter` (weights 100–900), `Outfit` (100–900), `JetBrains Mono` (100–800), `Instrument Serif` (400, normal/italic), and `DejaVu Sans` (400/700).
