{
  id = "control.native-cc";
  title = "Native minimega cc RON/gob protocol interoperability gate";
  kind = "control";
  status = "implemented-pending-live-gate";
  nativeCcCommit = "3284a63ba8f1486c46a88be06f8abb3fc7d15d53";
  guestBinary = "r9-cc";
  protocol = "ron-gob";
  note = "Safe-Rust RON/gob codec and native minimega cc agent are implemented and host-tested; the live pinned-minimega smoke gate is M2.1.";
}
