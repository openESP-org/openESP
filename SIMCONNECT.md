# SimConnect compatibility

openESP can serve SimConnect clients over TCP so existing FSX and
Prepar3D add-on programs can connect to it. Start it with
`--simconnect-port <port>`; it binds loopback only and is off by
default. Point the add-on's SimConnect client configuration at that
port, the same way a networked Prepar3D setup is configured.

The server speaks the FSX SP2 wire protocol (protocol version 4)
that Prepar3D inherited. It is a tested core subset, not the whole
API. Anything outside the subset gets a SIMCONNECT_EXCEPTION reply
naming the send id, never silence or a faked success.

## Supported

- `SimConnect_Open` (protocol versions 2 to 4 accepted)
- `SimConnect_MapClientEventToSimEvent`
- `SimConnect_TransmitClientEvent` for the user aircraft; event
  names dispatch into the same key-event handling XML gauges use,
  and unknown names return an exception
- `SimConnect_SetSystemEventState`
- `SimConnect_AddToDataDefinition` and
  `SimConnect_ClearDataDefinition`; datum names are validated at
  definition time against the variables the simulator actually
  publishes, so a bad name fails there, not later
- `SimConnect_RequestDataOnSimObject` for the user object with
  never, once, visual frame, sim frame and second periods, the
  changed and tagged flags, origin, interval and limit
- `SimConnect_SetDataOnSimObject` for numeric and fixed-string
  datums
- `SimConnect_SubscribeToSystemEvent` for Frame, Sim, Pause,
  SimStart, SimStop and AircraftLoaded
- `SimConnect_UnsubscribeFromSystemEvent`
- `SimConnect_RequestSystemState` for AircraftLoaded, Sim,
  DialogMode, FlightLoaded and FlightPlan

Data types are int32, int64, float32, float64 and the fixed string
types. Simulation variables resolve against the simulator variable
set (the same names and units XML gauges read), plus TITLE and
SIMULATION TIME. A variable the simulator does not publish is
rejected at definition time rather than returned as a fake zero.

## Not supported

- Named-pipe transport. Local Prepar3D clients that only look for
  the pipe will not find openESP; TCP-configured clients will.
- FSUIPC offsets and its shared-memory IPC.
- AI objects, weather station calls, facilities subscriptions,
  client data areas, menus, text, camera and mission calls, flight
  load/save, input mapping and notification groups.
- Data requests on objects other than the user aircraft, and
  `RequestDataOnSimObjectType`.
- LatLonAlt, XYZ, waypoint, init-position and marker-state datum
  types, and variable-length strings.
- Loading `dll.xml` modules in-process or launching `exe.xml`
  programs. Native modules are never executed; external programs
  connect over TCP. `esp-check` reports these entries per package.

No real Prepar3D add-on has been tested against this server yet;
verification so far is synthetic clients speaking the wire format
in the `esp-simconnect` tests. Report what a real add-on does.
