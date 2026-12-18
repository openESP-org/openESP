# Real weather

Goal: open the sim at a place and time, look out the real window
at the same place and time, see the same sky. Same coverage, same
cloud bases, same murk, same rain, sun and moon in the same place.
Exact cloud positions cannot match without satellite assimilation
(see limits), everything a human judges first can.

## Use

```
openesp --weather-report --location LTFG
openesp --weather-report --location 36.299,32.300
openesp --aircraft <folder> --location LTFG --real-time
openesp --aircraft <folder> --airport LTFG --live-weather
```

## Presets

--weather-preset clear|overcast|rain|storm|fog|snow applies a
fixed observation through the same path as a METAR, for
rendering and systems work that needs the same sky every run
(wet aprons, a convective cell, fog on the field). Nothing is
fetched and nothing depends on the clock. Presets conflict
with --live-weather and --location.

| Preset | Wind | Visibility | Precip | Layers (base AGL, cover) |
|---|---|---|---|---|
| clear | 270/6 kt | 50 km | none | none |
| overcast | 240/10 kt | 15 km | none | 600 m 100%, 1800 m 90% |
| rain | 220/14G22 kt | 6 km | rain 0.65 | 450 m 100%, 1200 m 95% |
| storm | 200/22G38 kt | 4 km | rain 0.9, convective, windshear | 700 m 85% CB, 2500 m 70% |
| fog | 180/2 kt | 350 m | none, fog | 60 m 100% |
| snow | 320/12G18 kt | 2.5 km | snow 0.7 at -2 C | 500 m 100%, 1500 m 90% |

Pressure, temperature and dewpoint are fixed per preset too
(see esp-weather preset). The preset re-applies every frame,
so cloud bases stay AGL-correct once the origin elevation
lands and gauge writes cannot drift it.

Sim time is real UTC now by default. `--real-time` says so
explicitly and conflicts with `--utc-time`. `--location` implies
live weather and sets the world origin. `--weather-report` prints
every fetched field with source and timestamp, then the
synthesized sky, then exits. `--weather-cache <dir>` sets where
raw responses are cached; offline, cached model data is used and
labelled with its age, never passed off as live.

## Sources

| Source | Data | Terms | Verified |
|---|---|---|---|
| NOAA Aviation Weather Center METAR/SPECI | wind, gust, visibility, present weather, cloud layers with CB/TCU, temp/dewpoint, pressure, station position, observation time | US government data, free; be polite, one area call per refresh | live 2026-12-16 |
| NOAA AWC TAF | forecast periods, TEMPO/PROB, expected cloud and weather | same | live 2026-12-16 |
| Open-Meteo forecast | cloud cover low/mid/high, CAPE, lifted index, freezing level, boundary layer, visibility, precipitation type and rate, weather code, temp/dewpoint/RH/wind on pressure levels, winds aloft | CC BY 4.0, credit "Weather data by Open-Meteo.com", free tier non-commercial, 10k calls/day; we make about one per refresh | live 2026-12-16 |
| RainViewer radar tiles | precipitation radar past frames and nowcast | free for personal use with attribution and link; not integrated yet, see limits | API live 2026-12-16 |
| GOES/Himawari on AWS Open Data | satellite imagery | NOAA/JMA open data, free; not integrated yet | bucket reachable 2026-12-16 |
| EUMETSAT EUMETView | Meteosat imagery over Europe/Africa | registration and licence terms apply to redistribution; not integrated | endpoint gave empty reply from the VM 2026-12-16 |
| Blitzortung lightning | strike network | community data, use restricted, no commercial use or redistribution without agreement; not integrated, lightning is inferred | site reachable 2026-12-16 |
| Upper-air soundings (Wyoming archive etc.) | observed profiles | free archive, slow and sparse (00/12 UTC); model pressure levels cover the same need hourly | not integrated |

## How the sky is synthesized

Source priority is the whole trick. A fresh METAR near the
position wins for what a human sees. The model fills what a
METAR cannot say. The TAF only trends.

- Cloud layers: METAR layers first, coverage FEW 19%, SCT 44%,
  BKN 75%, OVC 100%, base as reported. Kind from base, coverage
  and convection: stratus, stratocumulus, cumulus, altocumulus,
  altostratus, cirrus, towering cumulus, cumulonimbus. Tops from
  kind and CAPE, anvil height scaling with CAPE, shallow cloud
  capped near the freezing level.
- Model cloud by level (low/mid/high) is added where the METAR
  cannot see it, above a low overcast or away from stations.
  METAR trust falls with distance to the nearest station; past
  about 80 km the model grid describes the local sky better.
  Low model cloud base uses the lifted condensation level,
  125 m per degree of dewpoint spread.
- Model convection: CAPE over 1500 J/kg, lifted index under -3
  and showers in the model add a cumulonimbus system even when
  the station reports none overhead.
- Visibility: METAR first, model second, dewpoint spread as a
  floor so saturated air never renders crystal clear. Fog from
  visibility plus spread, haze is the remaining murk.
- Precipitation: model rate in mm/h (snow cm/h) to intensity,
  METAR intensity as a floor so reported rain always renders.
- Lightning probability: reported thunderstorm, model weather
  code 95+, or CAPE with rain. Inferred, not observed strikes.
- Turbulence from gust spread, convection and windshear as
  before, raised by high CAPE. Icing from humidity aloft in
  cloud near the freezing level.
- Wind, temperature, dewpoint, pressure: interpolated METAR
  area first, model second. Winds aloft from Open-Meteo
  pressure levels as before.
- Sun, moon, season: exact for latitude, longitude and UTC
  from the existing solar ephemeris. Real time is the default.
- Deterministic seed from position, hour and coverage: same
  data, same sky, every run. The pattern moves as data moves
  and clouds advect with the wind.

Historical and forecast scrub: the model fetch covers yesterday
through three days ahead with hourly interpolation, and the TAF
covers its validity window. METAR is latest only, so scrubbing
far from now leans on model plus TAF and says so in the report
notes.

## Limits, honestly

- Exact cloud positions do not match the window. That needs
  satellite cloud imagery assimilated into the cloud field
  (GOES/Himawari open data, Meteosat under EUMETSAT terms),
  projected onto the local sky and advected. That is the next
  step and the only way to literal position matching. Coverage,
  type, base, murk and precipitation already match.
- Model grid is about 2 to 11 km depending on region and the
  model run is hourly. A shower two streets away is not in it.
  Radar tiles (RainViewer, attribution required) would place
  precipitation areas properly; not integrated yet.
- Lightning is probability, not observed strikes. Blitzortung
  terms block casual integration.
- METAR cloud is what an observer or ceilometer sees overhead;
  a broken layer at the station can be clear 20 km away. Area
  interpolation softens this, it does not remove it.
- Free Open-Meteo tier is non-commercial. A commercial build
  needs their paid plan or a self-hosted model feed.
