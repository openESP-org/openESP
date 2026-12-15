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
All content access is read-only.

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
lowest priority first, so a model GUID in a higher folder replaces the
same GUID below it.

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

What does not merge yet: airport surfaces come only from the winning
folder, lower definitions of the same airport are not combined.
Exclusion and delete records are not applied, so placements a higher area
was meant to remove can still appear, and the same placement in two areas
loads twice. There is no geographic culling either: every discovered
folder is scanned and its object BGLs are loaded, so pointing
`--scenery-cfg` at a full stock installation is heavy. It is meant for
add-on sets until a persistent scenery index exists.
