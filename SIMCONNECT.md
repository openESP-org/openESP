# SimConnect compatibility

openESP can serve SimConnect clients so existing FSX and Prepar3D
add-on programs can connect to it. Two transports, both off by
default:

- `--simconnect-port <port>` binds loopback TCP. Point the add-on's
  SimConnect client configuration at that port, the same way a
  networked Prepar3D setup is configured.
- `--simconnect-pipe <name>` (Windows only) serves a named pipe,
  the local transport Prepar3D clients use by default. Use a name
  such as `openESP/SimConnect` and point the client configuration
  at it with `Protocol=Pipe` and `Port=openESP/SimConnect`.
  Registry-based pipe discovery is not implemented, so a client
  with no configuration at all will not find openESP.

The server speaks the FSX SP2 wire protocol (protocol version 4)
that Prepar3D inherited. It is a tested subset, not the whole API.
Anything outside the subset gets a SIMCONNECT_EXCEPTION reply
naming the send id, never silence or a faked success.

## Supported

- `SimConnect_Open` (protocol versions 2 to 4 accepted) and
  `SimConnect_Close`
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

Packet ids for client data, facilities, weather, AI, mission,
flight, input, menu, text and camera calls follow the FSX SP2
function order; they are reconstructed, covered by synthetic
client tests, and have not been verified against a real add-on
yet. If an id is wrong, that call is answered as some other call
or with a generic exception, so this is the first thing a real
add-on test has to check.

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
  calls, the EX1 event calls, and reserved keys. These are
  parsed and return exceptions (LOAD_FLIGHTPLAN_FAILED for a
  flight plan load).
- Waypoint, init-position and marker-state datum types, and
  variable-length strings.
- Loading `dll.xml` modules in-process or launching `exe.xml`
  programs. Native modules are never executed; external programs
  connect over TCP or the pipe. `esp-check` reports these entries
  per package.

No real Prepar3D add-on has been tested against this server yet;
verification so far is synthetic clients speaking the wire format
in the `esp-simconnect` tests. The named-pipe module was
cross-compiled for the Windows MSVC target on its own (a full
crate check needs the MSVC SDK headers for a C dependency), and
has not had a runtime test on Windows.
Report what a real add-on does.
