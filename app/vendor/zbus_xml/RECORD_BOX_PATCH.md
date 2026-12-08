MIT-licensed zbus_xml 4.0.0 from crates.io, corresponding upstream commit
25876f399b068749c337374505c35e92dc9e5872 (zbus_xml/). Upstream MIT notice
is included unchanged. This compatibility copy lets the current AccessKit
stack use quick-xml 0.41 (RUSTSEC-2026-0194 and RUSTSEC-2026-0195) without
removing Linux accessibility. The only code change handles the new separate
serializer error in the upstream non-exhaustive error enum.
Remove the override when the normal AccessKit stack no longer needs it.
