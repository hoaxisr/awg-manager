package events

import (
	"crypto/rand"
	"encoding/hex"
)

func OperationID() string { var id [12]byte; rand.Read(id[:]); return hex.EncodeToString(id[:]) }

// Event represents a server-sent event.
type Event struct {
	ID   uint64 `json:"-"`    // monotonic, sent as SSE "id:" field
	Type string `json:"type"` // SSE event type (e.g. "tunnel:state")
	Data any    `json:"data"` // JSON-serializable payload
}

// Tunnel lifecycle payloads.

// TunnelStateEvent is an internal dual-publish payload consumed by the
// connectivity monitor when the orchestrator reports a state transition.
// Like every bus event it also reaches SSE clients (the stream has no
// filter, api/events.go); the frontend ignores it and reacts to
// resource:invalidated hints instead.
type TunnelStateEvent struct {
	ID      string `json:"id"`
	Name    string `json:"name"`
	State   string `json:"state"`
	Backend string `json:"backend,omitempty"`
}

// TunnelDeletedEvent is an internal dual-publish payload emitted by the
// orchestrator after tunnel deletion. Reaches SSE clients unfiltered;
// the frontend ignores it.
type TunnelDeletedEvent struct {
	ID string `json:"id"`
}

// LogEntryEvent is sent for each new log entry. Bucket selects which
// frontend store consumes the event — sing-box logs are isolated from
// app logs so a noisy sing-box stream cannot evict tunnel/routing
// history from the same ring buffer.
type LogEntryEvent struct {
	Timestamp string `json:"timestamp"`
	Level     string `json:"level"`
	Group     string `json:"group"`
	Subgroup  string `json:"subgroup,omitempty"`
	Action    string `json:"action"`
	Target    string `json:"target"`
	Message   string `json:"message"`
	Bucket    string `json:"bucket"` // "app" | "singbox"
	// Повтор, свёрнутый в существующую запись (Timestamp — её первое
	// появление): Repeats — счётчик схлопнутых повторов, LastSeen — время
	// последнего. Клиент обновляет строку по составному ключу вместо append.
	Repeats  int    `json:"repeats,omitempty"`
	LastSeen string `json:"lastSeen,omitempty"`
}

// Traffic update payload (sent by Traffic Collector).
type TunnelTrafficEvent struct {
	ID            string `json:"id"`
	RxBytes       int64  `json:"rxBytes"`
	TxBytes       int64  `json:"txBytes"`
	LastHandshake string `json:"lastHandshake,omitempty"`
	StartedAt     string `json:"startedAt,omitempty"`
}

// Connectivity check result (sent by Connectivity Monitor).
type TunnelConnectivityEvent struct {
	ID        string `json:"id"`
	Connected bool   `json:"connected"`
	Latency   *int   `json:"latency"`
}

// Ping check log entry (sent by PingCheck service).
type PingCheckLogEvent struct {
	Timestamp   string `json:"timestamp"`
	TunnelID    string `json:"tunnelId"`
	TunnelName  string `json:"tunnelName"`
	Success     bool   `json:"success"`
	Latency     int    `json:"latency"`
	Error       string `json:"error"`
	FailCount   int    `json:"failCount"`
	Threshold   int    `json:"threshold"`
	StateChange string `json:"stateChange"`
	Backend     string `json:"backend,omitempty"`
}

// SingboxDelayEvent is emitted when a sing-box tunnel delay is measured.
type SingboxDelayEvent struct {
	Tag       string `json:"tag"`
	Delay     int    `json:"delay"`     // milliseconds; 0 = timeout
	Timestamp int64  `json:"timestamp"` // unix seconds
}

// GeoDownloadProgressEvent reports the live state of a geo .dat download.
// Total may be 0 when the server didn't send a Content-Length header.
type GeoDownloadProgressEvent struct {
	URL        string `json:"url"`
	FileType   string `json:"fileType"`   // "geosite" | "geoip"
	Downloaded int64  `json:"downloaded"` // bytes received so far
	Total      int64  `json:"total"`      // 0 when unknown
	Phase      string `json:"phase"`      // "download" | "validate" | "done" | "error"
	Error      string `json:"error,omitempty"`
}

// UpdateProgressEvent reports package transfer progress before opkg runs.
type UpdateProgressEvent struct {
	OperationID string `json:"operationId,omitempty"`
	Sequence    uint64 `json:"sequence,omitempty"`
	RetryUntil  int64  `json:"retryUntil,omitempty"`

	Phase      string `json:"phase"`
	Downloaded int64  `json:"downloaded"`
	Total      int64  `json:"total"`
}

// SingboxInstallProgressEvent reports lifecycle of an Install or Update
// flow for the managed sing-box binary. Total may be 0 when the server
// didn't send Content-Length. Byte counters are populated during
// "download" and "retry"; later phases report progress purely by name.
type SingboxInstallProgressEvent struct {
	OperationID string `json:"operationId,omitempty"`
	Sequence    uint64 `json:"sequence,omitempty"`
	RetryUntil  int64  `json:"retryUntil,omitempty"`

	RetryDelayMs int64  `json:"retryDelayMs,omitempty"`
	Op           string `json:"op"`         // "install" | "update"
	Phase        string `json:"phase"`      // "download"|"retry"|"activate"|"stop"|"start"|"done"|"error"
	Downloaded   int64  `json:"downloaded"` // bytes received so far
	Total        int64  `json:"total"`      // 0 when unknown
	Error        string `json:"error,omitempty"`
}

// ResourceInvalidatedEvent is the single state-invalidation hint.
// Replaces all per-resource state events (tunnel:state, server:updated,
// routing:*-updated, singbox:status, singbox:tunnel, tunnels:list,
// snapshot:*). The client uses Resource to look up the
// corresponding polling store and trigger an immediate refetch.
// Payload intentionally carries nothing beyond the key — the store is
// the single source of truth for data shape, and the client always
// re-reads via REST.
type ResourceInvalidatedEvent struct {
	Resource Resource `json:"resource"`
	// Reason is optional and for backend logs / debug. The frontend keys
	// off it in one place only: a store registered with a skip reason
	// (pingcheck "routine-check" for the tunnels snapshot) ignores it.
	// Examples: "tunnel-toggled", "ndms-restart".
	Reason string `json:"reason,omitempty"`
}
