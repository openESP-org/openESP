# Loading add-on scenery

Pass an add-on root containing a `Scenery` directory, or pass the directory
containing its BGL files directly. Directory and extension matching accepts
Windows-style capitalization. The loader selects the requested airport and
reads placements and model libraries from every discovered object BGL.
Textures resolve from the add-on's sibling `Texture` directory.

```powershell
cargo run --release -p openesp -- --aircraft C:\Users\user\Downloads\B737_800 --cockpit --airspeed 0 --engines-running --fuel-percent 100 --payload --scenery C:\Users\user\Downloads\LTFO --airport LTFO --runway 24
```

Use `--parking 0` in place of `--runway 24` to select a parking stand by its
zero-based index in the airport BGL. Runway names include a two-digit number
and optional designator, such as `06`, `24L`, or `09R`. These spawn options set
the starting airspeed and height above the local ground to zero and use the
authored heading. Omit `--engines-running` for the existing cold-start mode.

Folder loading centres the local world on the airport. Runway and parking
spawning then move the origin to the selected location. Fuel and payload
options continue to apply. Explicit BGL options remain available as an
alternative to folder discovery.

The current scene uses a flat ground plane. Discovering a BGL does not imply
that every section renders: terrain elevation, photoreal terrain and CVX
polygons still require the terrain pipeline; raster imagery and masks decode
but are not yet drawn by that pipeline. PBR models are reported as
unsupported. Supported MDL ground polygons load as placed library models.
Placed windsocks render with their authored pole height, sock length and
colours; the sock points downwind, droops in light air and extends at
about 15 knots, and a lighted windsock glows after dark. Placed beacons
render as a rotating lens fixture with the colour sequence for their
type (civilian or military airport, heliport or sea base), running at
night and in low visibility. Placed effects render only their static
particles, as coloured glow proxies sized and timed from the effect
definition in the simulator `Effects` folder and gated by the placement
`DAY`/`NIGHT`/`DAWN`/`DUSK` parameters; effects that cannot be resolved,
or whose particles all move, are counted in the startup log as not
rendered instead of being approximated. All content access is read-only.

## Discovering installed scenery

Instead of passing every folder by hand, point openESP at a `scenery.cfg`
and/or one or more Prepar3D add-on packages:

```powershell
cargo run --release -p openesp -- --aircraft C:\Users\user\Downloads\B737_800 --cockpit --airspeed 0 --engines-running --fsx-root "C:\Program Files (x86)\Microsoft Games\Microsoft Flight Simulator X" --scenery-cfg C:\ProgramData\Microsoft\FSX\scenery.cfg --airport LTFO --runway 24
cargo run --release -p openesp -- --aircraft C:\Users\user\Downloads\B737_800 --cockpit --airspeed 0 --engines-running --addon C:\Users\user\Documents\Prepar3D v5 Add-ons\LTFO --airport LTFO --parking 0
```

`--addon` may be repeated; each value is an `add-on.xml` file or a folder
containing one. `--scenery-cfg` and `--addon` combine with each other and
with `--airport`, `--runway` and `--parking`. They conflict with the
explicit single-source options `--scenery`, `--scenery-bgl`,
`--scenery-objects`, `--scenery-library` and `--scenery-textures`, because
discovery fills those in itself; combining them is rejected instead of
silently overwriting one source with another.

Priority, highest first: add-on packages in command-line order (inside a
package, scenery components by layer, a component without a layer topmost,
as in Prepar3D), then `scenery.cfg` areas by layer. The selected airport
is the first match in that order, so an add-on airport overrides the same
airport in a lower area. Without `--airport`, the first airport with
runways or helipads in priority order is selected. If the requested
airport is in none of the discovered folders, startup fails rather than
falling back to the stock airport of the same name. Placed-object and
library BGLs from every discovered folder are handed to the object loader
as priority layers, lowest first, so a model GUID in a higher folder
replaces the same GUID below it.

`scenery.cfg` areas: inactive areas are skipped. Remote areas are
reported and skipped. Absolute `Local` paths are used as-is. Relative
`Local` paths resolve against `--fsx-root` when given; otherwise against
the folder containing the `scenery.cfg`, then each of its parent folders
in turn, first match wins. FSX keeps `scenery.cfg` outside the install
root, so pass `--fsx-root` for a stock `ProgramData` file; the parent
search covers a cfg copied into the install root or a subfolder of it. A
missing area folder is reported by title and skipped, unless the area is
`Required=TRUE`, which fails startup.

Add-on packages: only active `Scenery` components load; other categories
(effects, SimObjects and so on) are ignored for now. Component paths
resolve relative to the `add-on.xml` folder unless absolute. A missing
component folder is reported and skipped.

Definitions of the selected airport merge across folders: parts a higher
folder does not delete (runways, helipads, aprons, taxiways) are combined
from lower folders, and `DeleteAirport` records remove the parts they name
from lower folders only. Exclusion rectangles likewise remove placed
library objects from lower-priority folders; objects in the same folder as
the exclusion stay. The same placement in two folders still loads twice
unless a higher folder excludes it.

Autogen annotations load from the `texture` folders of the discovered
scenery, lowest priority first, so a higher layer replaces the same
LOD13 cell below it. Photo scenery `.agn` files (fifteen base-4 digits
plus `an.agn`) place generic buildings, row houses and polygonal
buildings as instanced boxes whose heights follow the file height
distribution, scatter instanced trees inside rectangular and polygonal
vegetation areas, and place library objects through the same model
libraries and global models as BGL placements. Placement is culled to
15 km from the origin or `--scenery-radius-km`, whichever is smaller,
and capped at 80,000 buildings and 120,000 trees, nearest first; the
startup log reports placed, failed and dropped counts. Roof, wall
texture and tree species GUIDs come from the simulator autogen
descriptions (`.spb`), which are not decoded yet, so buildings and
trees are coloured proxies rather than the exact stock models, and
SpeedTree `.srt` models are not rendered. Land-class annotations named
after a ground texture (for example `001b2su1.agn`) are counted in the
log but not placed; the land-class trees already grow from the terrain
classification.

Loading is culled geographically. Folder scans read BGL headers first and
only parse airport sections; placement and exclusion files whose header
bounds are all beyond the cull radius from the selected airport are dropped
without parsing, as are individual placements beyond it. The radius is
50 km by default and set with `--scenery-radius-km` (0.1 to 500). Library
files are kept, but only models a retained placement references are decoded.

Folder scans are indexed persistently: the first scan of a folder records
each BGL file's size, modification time, header bounds and airport summaries
in `scenery-index.bin` in the user cache directory (`%LOCALAPPDATA%\openESP`
on Windows, `~/Library/Caches/openesp` on macOS, `$XDG_CACHE_HOME/openesp`
or `~/.cache/openesp` elsewhere). Later startups reuse entries whose size
and modification time still match, so only changed files are read again.
A corrupt or outdated index is ignored and rebuilt. Set
`OPENESP_SCENERY_CACHE` to another file path, or to `off` to disable the
index. Deleting the index file is always safe.
