# Habbo Danmark on DirPlayer (fork-specific)

Tooling for running the Habbo Danmark Shockwave client (`habbo.dcr` from images.habbo-danmark.com) in the
browser with DirPlayer. Everything Habbo-specific lives in this folder, so the fork stays easy to rebase on
`upstream/main`.

## Local dev harness

Prereqs: a local Odin server (game `127.0.0.1:12321`, MUS `12322`) with its DB, and a built polyfill.

```bash
export PATH=/opt/homebrew/opt/rustup/bin:$PATH   # rustup is keg-only on Homebrew
npm install
npm run build-vm && npm run build-polyfill
node habbo/dev-server.cjs                        # http://127.0.0.1:8090/?sso=<ticket>
```

Get a ticket by logging in to the local CMS and opening `/client`, or set `users.sso_ticket` in the **local**
DB.

What the harness does:
- Serves a page with the same `<embed sw1…sw6>` params as OdinCMS's `Views/Client/Index.cshtml`.
- Proxies `/assets/*` to `https://images.habbo-danmark.com`. Assets are same-origin and nothing is mirrored
  locally. `external_variables.txt` gets its asset URLs rewritten to the proxy.
- Bridges `ws://…/ws/game` and `/ws/mus` to Odin's TCP ports, through `DirPlayer.configureFlash({ socketProxy })`.
  With `NATIVE_WS` set the page talks to Odin's own WebSocket listener instead.

Env overrides: `PORT`, `ASSETS`, `GAME_HOST`, `GAME_PORT`, `MUS_PORT`, `SITE_URL`, and `NATIVE_WS` (for example
`ws://127.0.0.1:12323`): connect straight to Odin's WebSocket listener (`ws.port` in `server.ini`, paths `/game`
and `/mus`) instead of the harness's WS→TCP bridges.

Page params:
- `?sso=<ticket>`: the SSO ticket (`sw6`).
- `?forward=public,<roomId>`, `private,<roomId>` or `<type>,<id>`: room forward (`sw7`), as the CMS does it.
  For public rooms the harness adds Odin's `PUBLIC_ROOM_OFFSET` (1000), because the client navigates to the
  node id. Example: `forward=public,67` is the SnowStorm lobby.

Debug switches (env):
- `LOG_PACKETS=1`: log client→server header ids (with the start of each body) and server→client header
  counts per second, on the game socket.
- `LOG_BODIES=244,…`: with `LOG_PACKETS`, also log these server messages' bodies when they change.
- `DROP_VARS=cast.entry.27,…`: remove lines from `external_variables.txt` (experiments, e.g. freeing a cast slot).
- `SET_VARS=<file>`: `key=value` lines that replace (or add) variables in `external_variables.txt`, to try an
  `external_vars.php` change before making it on prod.
- `SET_TEXTS=<file>`: the same for `external_texts.txt` (e.g. `purse_ad_url=...` to try the purse ad).
- `LOCAL_ASSETS=<dir>`: serve a file from that folder instead of prod when its name matches the requested asset (try a
  rebuilt cast, e.g. `hh_room_private_wc.cct`, before uploading it).

## Room photographer

`photographer/`: a small service that photographs rooms (no avatars, pets, chat or interface) with this harness in
headless Chromium, for the CMS's featured rooms. See [photographer/README.md](photographer/README.md).

## Status (2026-11-16)
- Hotel view, SSO login, navigator, entering a room, room rendering and chat work.
- BattleBall and SnowStorm: full 2-player games work (lobby, create, join, start, walk, throw, score).
- Cast slots: the client has 38 dynamic cast slots. Prod's 27 `cast.entry.*` + 8 new `room.cast.*` + 4 game casts
  need 39, so a game's last cast fails to load. Fix (config only): drop `cast.entry.27=hh_window_class` and load it
  with the private room casts, `room.cast.private=["hh_room_private", "hh_room_landscapes", "hh_window_class"]`.
  Window furni only exist in private rooms, and those casts are temporary, so a game afterwards uses exactly 38.
  Test it with `DROP_VARS=cast.entry.27 SET_VARS=<file with that room.cast.private line>`.
- VM fixes so far:
  - `the displayTemplate` (Director 11 movie property) was missing, and the client reads it at start-up.
  - `image.paletteRef` gives the palette member (it gave a bare palette reference without `media`): Star Lounge copies
    `tImage.paletteRef.media` when the room opens, so the room stayed black.
  - Assigning `ancestor` on an instance whose script doesn't declare `property ancestor` now delegates down
    the existing chain instead of replacing it. Without that the gamesystem modules lose their ID, the
    SnowStorm turn manager never gets `update` calls, and nobody can walk.
  - Multiuser: a dropped `xtra("Multiuser")` instance now closes its socket, as Director's finalizer does.
    The client's SSO login connects twice and replaces the first instance; its socket used to stay open until
    the server timed it out. `breakConnection` now really closes the socket as well.
- The polyfill is about 15 MB (6.9 MB gzipped) because the WASM is embedded.

## The client in the whole window (`?fluid=1`)

`swStretchStyle="stage"` makes the stage as large as the embed (in window units; `100%` gives height 0), and
`swStretchHAlign` / `swStretchVAlign` = `center` place the movie in its middle (`player/stage.rs`; without them it stays in
the top left corner, as before). The movie keeps its coordinates: 0..720 x 0..540 is where it always was, and the rest of
the window is at negative and larger ones (a sprite counts as hidden off-screen left of or above the *window*, not at
negative coordinates). `(the stage).rect`, `the stageRight` ... and `(the stage).image` stay the movie's own area: the
client's scripts make pictures as large as the stage (with the window's size a guest room at 2560 x 1300 loaded at 23
frames a second) and cut photos out of its image. The window is `(the stage).pageRect`, in the movie's coordinates, a
property of DirPlayer's own. `(the stage).pageOffset = point(x, y)`, also DirPlayer's own, puts another point of the movie in
the middle of the window (movie pixels from the movie's middle; the movie's own area always stays inside the window): the
client centres every room by what is seen of it. The page's sizes have a lower limit, `max(720px, 100vw)`, so a small window scrolls. The
harness also sends `sw9='client.fluid=1'`, which makes the client's "Fluid Client Class" (in our `hh_room_pubfurni`) keep the
bars, the info stand and the hand at the window's edges. Works with `?large=1` on a screen of 1440 x 1080 or more. The
Canvas2D fallback knows neither the offset nor the edge, so a page should keep the fixed size without WebGL 2.

## Habbo-specific deviations from upstream

This fork runs Habbo Danmark only. Where Habbo and another movie need opposite behaviour, Habbo wins, and the
change is listed here so a rebase onto upstream can keep or drop it on purpose.

- **A soft edge around Habbo's fixed-size pictures** (`vm-rust/src/rendering_gpu/webgl2/soft_edge.rs`, WebGL 2 only; needs
  `swStretchStyle="stage"` and a sprite whose member is named `fluid_edge`, so no other movie gets it). In the client that
  fills the browser window the hotel view and the public rooms are pictures with straight sides in a larger black stage. The
  marker sprite isn't drawn: its rectangle is the picture, its blend the edge's width in movie pixels (8), and its depth
  the border between the picture (drawn before it) and the windows (after). Outside the rectangle the pass draws black and
  the border pixels carried outward (each shifted along the border by chance, more the further out, the same in every
  frame, so there are no streaks), thinning out in a 4x4 ordered dither; only colours of the picture, nothing blended,
  renewed every frame. A black outline
  that runs along the border is skipped for the colour behind it.
- **A room furni's sprite is under the mouse only where its picture shows something**
  (`vm-rust/src/player/habbo_hit.rs`; on unless the external param `habbo_room_hit=0` is given). Director goes by a
  sprite's rectangle (only Matte ink by the picture). Habbo's `validateEvent` mends that for a click on a white pixel of
  a Background Transparent furni and nothing else: a light layer (Add ink) takes every click in its rectangle unless
  the furni's `.props` marks it `#transparent`, which Sulake left out on a good many (cn_lamp's lit glow is 90 x 117 px
  around a lantern), and hovering goes by rectangles altogether, so the room bar named the furni whose rectangle was
  in front. For the sprites of floor furni (`pActiveObjList`) and wall items (`pItemObjList`) the hit test also
  passes where the picture is: white under ink 36; white or dim (every channel under 96) under the Add and Subtract
  inks 33, 34, 35, 38; alpha 0 in a 32-bit picture. Windows, the room and Habbos keep Director's rule. Checked in
  guest room 2119: around the lit lamp only the lantern and its pole select it, the grass and walkway behind it take
  the other clicks; the knot poster behind the forest wall, a stone lantern and walking work as before.
- **Room draw order from the furni footprints** (`vm-rust/src/player/habbo_depth.rs`; only with the external param
  `habbo_room_depth=1`, which the CMS web client and this harness set, and only in guest rooms). The client gives a
  room sprite `locZ = 1000 * (x + y + 1) + zshift` from the object's origin tile, so a furni's size doesn't count and
  neighbours on the same diagonal interleave their layers (Biblioteket: a chair's arm over a 2-tile shelf in front
  of it, a gate over a chair's seat but under its arm). Before drawing, the furni (`pActiveObjList`) and avatars/pets (`pUserObjList`) of "Room Component
  Class" are sorted: objects that both stand on the room floor (height map) on separate tiles by footprint (behind
  first; side by side, where the footprints only meet at a corner, the whole object whose frontmost layer the client
  draws last, so parts that reach past their tile such as a bear sofa's head stay in front; mirrored furni by the box
  they are drawn in); everything else keeps the client's order: shared tiles (sitting), huge mostly empty sprites,
  stacked furni (builders hide helper furni in stacks against the client's order), light and shadow effects
  (additive and subtractive inks, nearly transparent layers), each object's own layers, floor layers (shadows,
  carpets). Constraint cycles fall back to the client's order inside the cycle only (strongly connected components).
  Checked on Biblioteket and five busy guest rooms (Ss'S Gold Lounge, Casino Tripple 6ix Dices, Onsen, Gården's
  Skovtur, The Vault), then the 6 small and 6 big guest rooms with the most furni and 7 mazes: stacked builds draw as before. The sprites take their own depth
  values in that order, so walls, wall items and the interface keep their places, and Lingo still reads its own
  `locZ`; drawing and clicking use the new order. `?depth=0` in the harness draws by `locZ` alone. Furni casts are
  never changed for this. More rules (2026-11-30 and 2026-12-30):
  - In rooms drawn at 32 px the client leaves height out of every `locZ` (`pCorrectLocZ = 0` in the furni, Habbo and
    pet classes), so the layers of a stack on one tile tie and the sprite channel decides. The Sprite Manager takes
    channels from the front of its free list and puts them back at the end, so after a few rooms that order depends
    on where you were before (Gården's Skovtur's fence stones drawn over the building stones stacked on them, Ss'S
    Gold Lounge's money bags through its gold bars). Objects that share a tile are ordered with the depth the client
    gives them at 64 px (1000 per height unit); between tiles the flat depth stays.
  - Sprites of wall items and passive objects never follow a furni's sprite (the step that keeps a matte or shadow
    next to its object): a wall layer's depth can land within 4 of a furni layer's by chance (Junglen's jungle wall
    puts its backdrop layer 10000 back, next to a fire tower's layer, and the backdrop was drawn over the trees).
  - A canopy (a layer set in front of its furni's own tiles, in the air and wider than them: of the hotel's furni only
    the open parasols, `rare_parasol`, `ads_calip_parasol*` and `tiki_parasol`) is drawn over the Habbos and seats on
    the tiles it reaches, though they stand in front of its pole. The client sets it 1000 in front and takes 3 or 4 off,
    a Habbo on the next tile gets 1002, so the Habbo was drawn over the canopy.
  - A Habbo on a raised seat (0.1 or more above a plain chair) is drawn behind the seat's layers that are set to its
    height or more: the arm of `xmas11_luxsofa1/2/3`, the back of `gothic_sofa`. By the client's numbers the original
    draws both of these the other way round; this is a deliberate difference.
- **No sprite tint on 32-bit bitmaps under ink 0/8/9** (WebGL2 `sprite_tints_32bit`, Canvas2D `sprite_tints` in
  `drawing.rs`). Fuse windows pass an element's `#color`/`#bgColor` to `copyPixels` (into the element's 32-bit
  buffer, which tints it) and to the sprite that shows the buffer, so tinting on the sprite too applied it twice
  (pet status window: 224 grey instead of #EFEFEF). Upstream tints there for Coke Studios' DiscoLight. Explicit
  `copyPixels` colours, text, shapes, film loops, indexed bitmaps and ink 36 are unchanged.
