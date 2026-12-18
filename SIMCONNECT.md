# SimConnect compatibility

openESP can serve SimConnect clients so existing FSX, Prepar3D
and MSFS add-on programs can connect to it, including external
study-level apps that run their systems in their own process
(see FENIX.md). Transports are off by default:

- `--simconnect` serves MSFS discovery: the default named pipe
  `Microsoft Flight Simulator\SimConnect` and the custom pipe on
  Windows, IPv4 port 500, IPv6 port 501, and the
  `SimConnect_Port_IPv4` registry value under
  `HKCU\Software\Microsoft\Microsoft Games\Flight Simulator`
  (restored on exit), so a client with no SimConnect.cfg finds
  openESP the way it finds MSFS.
- `--simconnect-xml <path>` serves per a SimConnect.xml server
  configuration: SimConnect.Comm sections with Protocol Pipe,
  IPv4 or IPv6, Scope, Port, MaxClients, MaxRecvSize, Disabled.
  Pipe port 0 means the default pipe.
- `--simconnect-port <port>` binds loopback TCP, and
  `--simconnect-pipe <name>` (Windows only) serves one named pipe.
- `--exe-xml <path> --allow-external <name>` launches allowlisted
  Launch.Addon external programs from exe.xml, imply discovery,
  and stops them on exit unless `--leave-external-running`.
  Only absolute existing paths run, never through a shell, and
  disabled or ManualLoad entries never run.
- `--simconnect-log` (or OPENESP_SIMCONNECT_LOG) logs every
  packet id, name and exception to stderr.

The server speaks FSX RTM through MSFS 2024 SunRise wire
protocols 2 to 6; replies use the protocol the client opened
with, and RECV_OPEN reports the matching SimConnect version.
It is a tested subset, not the whole API. Anything outside the
subset gets a SIMCONNECT_EXCEPTION reply naming the send id,
never silence or a faked success.

## Supported

- `SimConnect_Open` (protocol versions 2 to 6 accepted, client
  name and protocol logged) and `SimConnect_Close`
- `SimConnect_MapClientEventToSimEvent`; an empty event name is a
  client-only custom event
- `SimConnect_TransmitClientEvent` for the user aircraft; event
  names dispatch into the same key-event handling XML gauges use,
  unknown names return an exception, and the event is delivered to
  every client that mapped that name, including the sender.
  Events originating from the keyboard or gauges are not delivered
  to clients.
- `SimConnect_SetSystemEventState`
- Notification groups (`AddClientEventToNotificationGroup`,
  `RemoveClientEvent`, `SetNotificationGroupPriority`,
  `ClearNotificationGroup`) are accepted and stored, but priority
  masking is not applied: a masked event still reaches the sim.
  `RequestReservedKey` returns an exception.
- `SimConnect_AddToDataDefinition` and
  `SimConnect_ClearDataDefinition`; datum names are validated at
  definition time against the variables the simulator publishes
  (some only for some aircraft or flight phases; those read as
  zero until published), so a bad name fails there, not later.
  `L:` local variables are accepted, read as zero until a gauge or
  client sets them, and can be written.
- `SimConnect_RequestDataOnSimObject` for the user object and
  AI objects with never, once, visual frame, sim frame and
  second periods, the changed and tagged flags, origin,
  interval and limit
- `SimConnect_RequestDataOnSimObjectType`: user returns the
  user aircraft (object id 0), all returns it and every AI
  object, aircraft returns it and AI aircraft, and helicopter
  returns AI rotorcraft. Boat and ground types return no
  packets; simulated objects appear under all only, as their
  category is not tracked. A nonzero radius in meters filters
  AI objects by distance from the user aircraft.
- `SimConnect_SetDataOnSimObject` for numeric and fixed-string
  datums, including `L:` variables, on the user object and on
  AI objects the caller owns and controls (below). Struct
  datums are read-only.
- `SimConnect_SubscribeToSystemEvent` for Frame, Sim, Pause,
  SimStart, SimStop, AircraftLoaded, 1sec, 4sec, 6hz,
  FlightLoaded, FlightSaved, FlightPlanActivated, ObjectAdded,
  ObjectRemoved, Crash, CrashReset, Sound and View.
  ObjectAdded and ObjectRemoved fire with the AI object id.
  Events that cannot happen here (crash, flight load) are
  accepted and never fire.
- `SimConnect_UnsubscribeFromSystemEvent`
- Client data areas: `MapClientDataNameToID`, `CreateClientData`
  (including the read-only flag), `AddToClientDataDefinition`
  (explicit offsets and auto offsets), `ClearClientDataDefinition`,
  `RequestClientData` (all periods including on-set, changed and
  tagged flags, origin, interval, limit) and `SetClientData`
  (untagged and tagged; only the first unit of a multi-unit set is
  applied). Areas are shared between clients, persist for the
  session, and are zero filled until set; requesting an area
  nobody created yet returns zeros rather than an exception.
  Areas are capped at 8192 bytes.
- Facilities: `RequestFacilitiesList`, `SubscribeToFacilities`
  and `UnsubscribeToFacilities`. Lists carry the facilities
  within 200 km of a scan centre at the aircraft, found in the
  installed simulator's stock APX, NVX and ATX files and the
  loaded scenery layers, nearest first, rescanned in the
  background after moving 100 km from the centre. Airports carry
  ident, region, position and elevation. VOR lists carry VOR and
  ILS stations (ident, region, position, elevation, magnetic
  variation, frequency in Hz, and flags for nav signal,
  localizer, glide slope and DME with the localizer heading and
  glide slope position and angle when those subrecords exist).
  NDB lists carry ident, region, position, elevation, magnetic
  variation and frequency in Hz. Waypoint lists carry enroute
  and terminal waypoints (ident, region, position, magnetic
  variation; altitude is zero, the BGL waypoint record has
  none). Later scenery layers override stock records with the
  same ident and region. Until the first scan lands, and with no
  install or scenery to scan, the airport list holds the loaded
  airport only and the other lists are empty. Subscribers are
  sent the full list again when it changes, not only the
  additions.
- Weather: `WeatherRequestInterpolatedObservation`,
  `WeatherRequestObservationAtStation`,
  `WeatherRequestObservationAtNearestStation`,
  `WeatherCreateStation`, `WeatherRemoveStation`,
  `WeatherSetObservation` and `WeatherRequestCloudState`.
  Observations are METAR strings. With live weather, station
  observations come from the real reports; otherwise the current
  ambient conditions are formatted as METAR, with no time group
  rather than a fabricated one. Interpolated requests return the
  ambient observation; there is no spatial interpolation model.
  SetObservation applies wind, visibility, temperature/dewpoint
  and pressure immediately; the transition time is ignored.
  Cloud state is a uniform 64 by 64 grid at the modelled cloud
  cover, not a sampled cloud field. Create and remove station
  send no reply packet; failures return an exception.
- `SimConnect_RequestSystemState` for AircraftLoaded, Sim,
  DialogMode, FlightLoaded and FlightPlan
- `SimConnect_RequestNotificationGroup` is accepted; dialog mode
  never happens here, so there is nothing to deliver
- Menus and text: `MenuAddItem`, `MenuDeleteItem`,
  `MenuAddSubItem` and `MenuDeleteSubItem` put items in a menu
  bar drawn over the scene; clicking an item sends its event id
  with its data value, and clicking a parent opens its
  sub-items. Re-adding an event id replaces the item; deleting
  an unknown id returns UNRECOGNIZED_ID. `SimConnect_Text`
  draws print, scroll and menu text over the scene in the
  requested colour for the requested duration (zero stays until
  replaced or removed with empty text), sends DISPLAYED, and
  sends REPLACED, REMOVED or TIMEOUT as the text comes down.
  Scroll text is shown as a static block, not scrolled. While
  menu text is up, the digit keys pick a choice and the client
  gets MENU_SELECT_1 to MENU_SELECT_10 as event data. Items and
  text are removed when their client closes or disconnects.
- `SimConnect_CameraSetRelative6DOF`: the offset from the eyepoint
  (delta in meters, clamped to 5 m per axis; pitch, bank and
  heading in degrees, clamped to the SDK ranges) moves and turns
  the view; the ignore-field
  value keeps a field, and the offset clears when the client
  disconnects or closes. A manual camera reset drops the offset
  until the client sends it again, as head-tracking clients do
  every frame

- AI traffic: `SimConnect_AICreateNonATCAircraft`,
  `SimConnect_AICreateParkedATCAircraft` and
  `SimConnect_AICreateSimulatedObject` resolve the container
  title across the discovered SimObjects in the install roots
  (the `--fsx-root` root, discovered installs, the install the
  user aircraft came from, and the user container itself),
  load the exterior MDL model and its textures at runtime, and
  draw it as a dynamic model instance. Success sends the
  assigned object id for the call's request id; a title that
  resolves nowhere, a model that fails to load, a parked
  airport that is not in the facilities list, or more than
  512 live and pending objects returns CREATE_OBJECT_FAILED
  and assigns no id. There are no state-only objects: an
  object exists only once its model is in the renderer.
  Loading happens on the frame thread, so a create can hitch
  one frame. Container titles are scanned on the first
  create and loaded models are cached by title, so repeat
  creates of the same title are cheap; containers installed
  after the first create need a restart. NonATC and simulated objects start under the
  caller's control at the init position (altitude in feet,
  pitch nose-down positive, bank left positive, as the
  PLANE PITCH/BANK variables read). Parked aircraft sit on
  the ground at the airport reference point from the
  facilities list, heading north; there is no parking spot
  data. They stay put under ATC until the owner calls
  `SimConnect_AIReleaseControl`, after which the owner drives
  them like NonATC objects. `SimConnect_AIRemoveObject`
  removes an owned object; removing or releasing the user
  aircraft is ILLEGAL_OPERATION, and another client's object
  is UNRECOGNIZED_ID. A client's objects and pending creates
  are removed when it closes or disconnects. Data definitions
  on an AI object read its title, ATC ID (the tail number,
  settable with the other ATC strings), latitude, longitude,
  altitude, pitch, bank, heading (magnetic and gyro read as
  true), airspeed, ground and total velocity, vertical speed,
  world and body velocity (body axes from heading only),
  on-ground and the LatLonAlt and XYZ structs. Ground speed
  and vertical speed follow position sets over time, so an
  owner driving by position alone gets sane velocities.
  Position, attitude, airspeed, on-ground and velocity datums
  are settable on a controlled object; other numeric datums
  store and read back what the owner set and read zero until
  then, as an AI object has no systems model. The first model
  LOD is drawn with no animation state, so gear, flaps and
  props stay as modelled, and there is no AI sound, wake or
  collision with the user aircraft.

Radio state is seeded and shared with gauges: COM active and
standby frequencies (118.0 and 121.5 MHz), COM transmit and
receive, ADF frequencies and the transponder code (1200) and
ident. The COM tuning events (BCD16 and Hz set, swap, whole and
fraction inc/dec), `XPNDR_SET` (BCD code) and the ident events
dispatch like the NAV radio events. COM spacing is 25 kHz;
8.33 kHz channels are not modelled, and there is no RF or ATC
model behind the frequencies.

Data types are int32, int64, float32, float64, the fixed string
types, LatLonAlt (plane latitude/longitude in degrees, altitude in
meters) and XYZ (body-axis velocity in meters per second).
Simulation variables resolve against the simulator variable set
(the same names and units XML gauges read), plus TITLE, the ATC
ID, AIRLINE, FLIGHT NUMBER, TYPE and MODEL strings (empty until
a client or gauge sets them), SIMULATION TIME, SIMULATION RATE
and IS SLEW ACTIVE (always 0; there is no slew mode). A variable
the simulator does not publish, string variables included, is
rejected at definition time rather than returned as a fake zero
or empty string.

MSFS calls: `SimConnect_TransmitClientEvent_EX1` (five data
words, EVENT_EX1 to protocol 5/6 clients, legacy event to
older), `RequestFacilitiesList_EX1`,
`SubscribeToFacilities_EX1` and `UnsubscribeToFacilities_EX1`
(in-range and out-of-range request ids; lists resent whole),
`AddToFacilityDefinition` with `RequestFacilityData` and
`RequestFacilityData_EX1` for flat fields (name, ICAO, region,
latitude, longitude, altitude, magvar, frequency, localizer,
glide slope; nested runway and taxi structures not modelled),
and input events: `EnumerateInputEvents`, `GetInputEvent`,
`SetInputEvent`, `SubscribeInputEvent`,
`UnsubscribeInputEvent` and `EnumerateInputEventParams` over
the B:, H: and L: variables the loaded aircraft publishes,
hash-addressed with a session-stable FNV-1a hash that
enumeration hands to the client. There is no
RequestDataOnSimObject_EX1 in the SDK; the EX1 data family is
the facilities one. B: and H: datums are also accepted in
ordinary data definitions.

Packet ids were audited against the open node-simconnect
client, which speaks the wire protocol directly, and the MSFS
SDK reference. They match through the FSX calls and the MSFS
additions (TransmitClientEvent_EX1 0x44, facilities EX1
0x45 to 0x4a, input events 0x4f to 0x54; receive ids
EVENT_EX1 27, FACILITY_DATA 28, ENUMERATE_INPUT_EVENTS 34).
They have not been verified against the official SimConnect
DLL or a real add-on yet; `--simconnect-log` exists so the
first real test names any mismatch immediately.

## Not supported

- FSUIPC offsets and its shared-memory IPC.
- AI flight plans and ATC: `SimConnect_AICreateEnrouteATCAircraft`
  returns CREATE_OBJECT_FAILED and
  `SimConnect_AISetAircraftFlightPlan` on a live object returns
  ILLEGAL_OPERATION, as there is no flight plan, ATC, taxi or
  AI flight model to place or fly an enroute aircraft. Parked
  aircraft do not taxi or depart on their own. Transmitting a
  client event to an AI object returns ILLEGAL_OPERATION.
- Mission calls, flight load/save and flight plan load, input
  mapping, `SetSystemState`, weather thermals and weather mode
  calls, CommBus, flow and camera-definition calls, and
  reserved keys. These are parsed where known and return
  exceptions (LOAD_FLIGHTPLAN_FAILED for a flight plan load).
- Waypoint, init-position and marker-state datum types, and
  variable-length strings.
- Loading `dll.xml` modules in-process. Native modules are
  never executed. exe.xml external programs launch only when
  allowlisted by name, as above.

No real Prepar3D or MSFS add-on has been tested against this
server yet; verification so far is synthetic clients speaking
the wire format in the `esp-simconnect` tests, including a
protocol 6 study-app stand-in. The named-pipe and registry
code is Windows-only and has not had a runtime test on
Windows. Report what a real add-on does, with
`--simconnect-log` output.
