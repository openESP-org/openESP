# Aircraft systems

How the simulator variables and key events behind XML gauges,
model animations and SimConnect clients behave, and where the
model stops. Event and variable names follow the FSX Acceleration
SDK and the Prepar3D SDK simulation variable list:

- FSX event IDs: https://www.rikoooo.com/FSX_Acceleration_SDK/Core%20Utilities%20Kit/Variables/Event%20IDs.htm
- FSX simulation variables: https://www.rikoooo.com/FSX_Acceleration_SDK/Core%20Utilities%20Kit/Variables/Simulation%20Variables.html
- Prepar3D simulation variables: https://www.prepar3d.org/SDKv6/sdk/references/variables/simulation_variables.html

## Electrical

Buses come from the aircraft.cfg [electrical] definition: main,
avionics, battery, hot battery and one generator bus per engine.
Battery voltage follows charge, generator voltage is regulated
and cuts in with shaft speed, circuit loads drain or charge the
battery, and each circuit publishes its CIRCUIT ... ON variable
only when its bus is at or above the circuit minimum voltage.

The APU follows the FSX Acceleration model: APU_STARTER spools
APU PCT RPM toward 100 percent over roughly half a minute,
APU_PCT_STARTER drops out past 50 percent, and with
APU_GENERATOR_SWITCH_SET on, APU GENERATOR ACTIVE feeds the main
bus at generator voltage once RPM passes 95. APU_OFF_SWITCH
shuts it down and clears the generator switch. APU fuel burn and
bleed air for pneumatic engine starting are not modelled; the
starter circuit is electrical.

External power is available on the ground
(EXTERNAL POWER AVAILABLE:1), TOGGLE_EXTERNAL_POWER switches
EXTERNAL POWER ON:1, and it feeds the main bus at generator
voltage and charges the battery like a generator.

When a [LIGHTS] effect file is missing (stock .fx without an
FSX root), a fallback sprite is synthesized by light kind:
red flashing beacon, white strobe, red/green nav by side,
warm landing/taxi glow. With the real .fx present it wins.

LIGHT STATES is the FSX bitmask of light switches: nav 1,
beacon 2, landing 4, taxi 8, strobe 16, panel 32, recognition
64, wing 128, logo 256, cabin 512. Exterior light sprites and
spotlights additionally require the matching light circuit to
be powered.

## Engines

Turbine cold start: starter cranks N2, ignition lights the
engine past about 19 percent N2 with the fuel valve open
(master ignition and mixture lever), then it spools to idle and
keeps running with the starter off. Closing the fuel valve
flames it out. Published indications include TURB ENG N1/N2,
corrected N1/N2, ENG N1 RPM, GENERAL ENG RPM (fan speed, so
model animations reading it in degrees per second spin), EGT,
oil pressure, fuel pressure and bleed air derived from spool
state. Fuel quantity, capacity and left/right sums come from
the tank model and decrease with burn.

## Hydraulics

Pressure follows engine-driven pumps (shaft speed against
min_pct_rpm_for_max_pressure) or electric pumps with the
hydraulic switch and circuit on. HYDRAULIC PRESSURE:1..3,
ENG HYDRAULIC PRESSURE and BRAKE DEPENDENT HYDRAULIC PRESSURE
publish the same system pressure; separate green/blue/yellow
circuits, accumulators and leaks are not modelled. Hydraulic
fraction scales flap, gear and spoiler travel and control
authority where the aircraft configures hydraulic boost.

## Autopilot and autothrottle

Heading hold banks toward AUTOPILOT HEADING LOCK DIR within
AUTOPILOT MAX BANK, altitude and vertical speed hold drive the
elevator, wing leveler levels the wings. Losing electrical
power disengages the autopilot.

Autothrottle follows FSX semantics: AUTO_THROTTLE_ARM arms it,
AP_AIRSPEED_HOLD / AP_MACH_HOLD select the speed mode,
AP_SPD_VAR_SET and AP_MACH_VAR_SET set the target, and it drives
all throttle levers with a PI controller even when the
autopilot master is off. AUTOTHROTTLE ACTIVE reports engagement.
AUTO_THROTTLE_TO_GA commands full thrust. Managed modes, thrust
limits by phase and alpha floor are aircraft gauge logic, not
host behaviour.

## Time

E: and P: ZULU TIME publish UTC seconds of day, ABSOLUTE TIME
and SIMULATION TIME publish elapsed sim seconds, LOCAL TIME
currently equals UTC (no timezone database).

## 2D panel windows and scripted runs

--panel-window N shows a 2D panel window (Window00, Window16,
...) as a live overlay with its background bitmap, gauges and
mouse areas. This is where popup FMC, overhead and throttle
panels live on aircraft whose VC texture has no FMC.

--script file replays timed actions at one sim second per
rendered frame for deterministic screenshots and logs:

    0 log
    2 event TOGGLE_MASTER_BATTERY
    5 event APU_STARTER
    40 click 162 300
    45 log

Events are FSX key events with optional =value, click is in
panel window image coordinates, log prints one systems state
line (buses, APU, N1/N2, fuel, hydraulics, speed, altitude,
autopilot modes, gear, flaps, lights) plus a gps line (route
title, active waypoint, distance, bearing, ETE, weather).
Two more actions enter routes planner style:

    0 route LOWK KFT GRZ LOWW
    10 directto LOWG

## GPS and flight plan

C:fs9gps is a real host now (esp-nav gps): a navigation
database, the active flight plan, ICAO search, nearest lists
and facility cursors behind the calculator variables FMC and
ND gauges use. The database starts from a small built-in
fixture (Klagenfurt to Vienna corridor, Gazipasa, Istanbul)
and BGL facilities from the installed sim and scenery layers
merge over it in the background within 200 km, rescanning as
the aircraft moves. The loaded scenery airport joins with its
runways.

Routes enter through --flight-plan 'LOWK KFT GRZ LOWW', the
script route action, or calculator writes: the FMC direct-to
flow (FlightPlanNewWaypointICAO then
FlightPlanDirectToDestination), FlightPlanAddWaypointICAO to
insert after the FlightPlanWaypointIndex cursor, and
FlightPlanDeleteWaypoint to remove the cursor waypoint.
FlightPlanActiveWaypoint writes activate a leg. The active
waypoint sequences within half a nautical mile. Reads cover
title, waypoint count, cursor ident, lat, lon and altitude,
leg distance and magnetic heading, remaining distance and
total, ETE and ETA, departure and destination, search matches
(IcaoSearchEnterChar and friends), nearest airport, VOR, NDB
and intersection lists, waypoint airport runways and
frequencies, and GeoCalc distance and bearing. Unknown
fs9gps variables still store gauge state, because FMC macros
park their own variables in the same namespace.

The A:GPS variables ND and PFD gauges read publish from the
same plan: WP NEXT ID, LAT, LON and ALT, WP DISTANCE,
BEARING, DESIRED TRACK, CROSS TRK and ETE, flight plan count
and index, direct-to flags. Route legs also publish as
OPENESP ROUTE LEG IDENT, LAT, LON, BEARING, DISTANCE and
ACTIVE, indexed from 1, for map drawing. The fs9gps CustomDraw
map element itself is not rendered yet, and no approach
procedures exist in the database, so approach variables
honestly report none loaded.

Ground handling: breakaway resistance is about 1.8 times
rolling resistance at a standstill and fades by walking
speed, so idle thrust neither creeps a parked aircraft nor
needs brakes to hold it, while the same thrust sustains a
slow taxi. Nosewheel steering is full travel to 8 m/s and
fades to a fifth by 35 m/s.

Sounds: engine level follows N1 and wind level follows
airspeed through the authored envelopes. With no audio device
the sim runs silent instead of failing.

## Known gaps

- Legacy FS9 gauge mouse areas (<Mouse><Area> with <Click>
  scripts) are collected alongside FSX MouseArea, so FS9-era
  FMC keypads respond to clicks. One Project Airbus FMC gauge
  bug is known: its RTE button script pops the calculator
  stack once too often, which FSX tolerates silently; here the
  click is logged and ignored instead of ending the flight.
- CG PERCENT publishes a fixed 25 percent; the loading model
  does not compute a live centre of gravity yet.
- fs9gps CustomDraw maps (ND route drawing) are not rendered;
  route legs publish as variables instead. No approach
  procedures in the nav database yet.
- No IRS alignment, ADIRU, bleed/pack/pressurization model
  beyond published variables, or fire detection beyond switches.
