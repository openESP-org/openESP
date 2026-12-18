# External study-level apps (Fenix pattern)

openESP does not include, bundle or redistribute Fenix or any
other vendor aircraft. The user installs their own copy. What
openESP provides is the simulator side those programs expect:
an MSFS-compatible SimConnect server (protocols 5 and 6), the
default discovery pipe and registry port on Windows, exe.xml
launch of allowlisted external programs, L: variables, client
data areas, EX1 events and input events. The vendor program
runs in its own process, keeps its encrypted systems, and
talks to the aircraft over SimConnect, exactly as it does with
MSFS. No vendor binary is read, decrypted or modified, and no
licence check is bypassed; if the vendor program refuses to
run against a non-MSFS server, that is its decision to make.

This has not been tested against a real Fenix install yet.
The synthetic study-app client in the esp-simconnect tests
proves the wire surface; only a real test on Windows settles
whether Fenix needs anything beyond it, such as a WASM bridge
module inside the sim or private client-data layouts.

## Test steps on Windows

1. Install Fenix normally, so its Community package and its
   exe.xml entry exist. Note the Launch.Addon name and path in
   exe.xml; do not edit the vendor files.
2. Build openESP and start it with the Fenix aircraft package
   scenery of your choice, plus:

   ```
   openesp --simconnect-log --exe-xml <path to exe.xml> --allow-external "<Launch.Addon name>"
   ```

   `--exe-xml` implies MSFS discovery: default pipe
   `Microsoft Flight Simulator\SimConnect`, IPv4 port 500 and
   the registry port value. Only the allowlisted name launches;
   everything else in exe.xml is reported and skipped.
   External apps are stopped when openESP exits unless
   `--leave-external-running` is passed.
3. Watch stderr. Expected lines: listening on the named pipe,
   launched external app, then `client "..." connected,
   protocol 5` or `protocol 6`, then packet names as the app
   subscribes. Exceptions log their send id; the packet log
   line before an exception names the call that failed.
4. In the cockpit, check the displays power up, switches move
   systems, and the FMC responds. Report the first exception
   or the first thing that does not move, with the log around
   it. That log is the bug report.

If the app never connects, check in order: the pipe line in
the log, whether another sim already owns the default pipe or
port 500, and whether a SimConnect.cfg beside the vendor
program points it somewhere else.

## Known gaps before the real test

- Packet ids follow the open node-simconnect client and the
  MSFS SDK reference; they have not been verified against the
  official SimConnect DLL or a vendor program yet.
- Input events enumerate B:, H: and L: variables the loaded
  aircraft publishes. An MSFS aircraft whose behavior XML has
  not run publishes none, so enumeration can be empty until
  behavior execution lands.
- Facility data definitions support flat fields (name, ICAO,
  region, latitude, longitude, altitude, magvar, frequency,
  localizer, glide slope). Nested runway, taxi and approach
  structures are not modelled.
- WASM gauge modules and HTML/JS instruments are not hosted
  yet. An aircraft that needs those inside the sim will load
  its model and cfg, and its external systems can still talk
  over SimConnect, but its in-sim displays stay dark.
