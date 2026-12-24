package managed

import (
	"errors"

	"github.com/hoaxisr/awg-manager/internal/signature"
)

// DefaultMTU is applied when the server has no explicit MTU. The same value
// is set on the router interface and written into generated peer configs.
const DefaultMTU = 1376

// effectiveMTU resolves a stored/requested MTU: 0 (unset) means DefaultMTU.
func effectiveMTU(mtu int) int {
	if mtu == 0 {
		return DefaultMTU
	}
	return mtu
}

// CreateServerRequest contains parameters for creating a managed WireGuard server.
type CreateServerRequest struct {
	Address     string `json:"address"`               // e.g. "10.0.0.1"
	Mask        string `json:"mask"`                  // e.g. "24" or "255.255.255.0"
	ListenPort  int    `json:"listenPort"`            // 1-65535
	Description string `json:"description,omitempty"` // user-facing display name; defaults to ManagedServerDescription if empty
	Endpoint    string `json:"endpoint,omitempty"`    // custom endpoint (IP or domain)
	DNS         string `json:"dns,omitempty"`         // custom DNS for client configs
	MTU         int    `json:"mtu,omitempty"`         // MTU for the server interface and client configs; 0 = DefaultMTU
	GenerateASC *bool  `json:"generateAsc,omitempty"` // nil/true => generate ASC on create; false => skip
	// Mode — протокол сервера: "" — AWG 2.0 (как было), ModeAWG31 — AWG 3.1
	// (ASC прошивки 5.02.A.11+, #688). Выбирается только при создании.
	Mode string `json:"mode,omitempty"`
}

// ModeAWG31 — сервер AWG 3.1: защита заголовков и случайные хвосты в ASC прошивки.
const ModeAWG31 = "3.1"

// ErrASC3Unsupported — режим 3.1 на прошивке, чей ASC не знает параметров 3.x.
var ErrASC3Unsupported = errors.New("сервер AWG 3.1 требует KeeneticOS 5.02.A.11 или новее")

// ShouldGenerateASC resolves optional GenerateASC with backward-compatible
// default=true for callers that do not send the field.
func (r CreateServerRequest) ShouldGenerateASC() bool {
	return r.GenerateASC == nil || *r.GenerateASC
}

// UpdateServerRequest contains parameters for updating the managed server.
//
// Description, Endpoint, DNS, and MTU are pointers so callers can distinguish
// "absent" (preserve existing) from "explicit set" (including empty/zero).
//
// Semantics: nil pointer = preserve, non-nil pointer = set to that value.
// Sending an empty string or zero value via a non-nil pointer DOES clear the
// stored field. This is the cleanest way to support clearing without
// inventing a sentinel value, and it matches what the frontend can express.
type UpdateServerRequest struct {
	Address     string  `json:"address"`
	Mask        string  `json:"mask"`
	ListenPort  int     `json:"listenPort"`
	Description *string `json:"description,omitempty"`
	Endpoint    *string `json:"endpoint,omitempty"`
	DNS         *string `json:"dns,omitempty"`
	MTU         *int    `json:"mtu,omitempty"`
}

// AddPeerRequest contains parameters for adding a peer to the managed server.
type AddPeerRequest struct {
	Description string `json:"description"`
	TunnelIP    string `json:"tunnelIP"` // e.g. "10.0.0.2/32"; empty — AddPeer allocates the first free one
	DNS         string `json:"dns,omitempty"`
	// ClientAllowedIPs — строка AllowedIPs в .conf клиента, CIDR через запятую;
	// пусто — весь трафик (#713). RemoteSubnets — сети за клиентом (IPv4 CIDR):
	// allow-ips пира и маршруты на роутере; отсутствие поля = пусто = снять все.
	ClientAllowedIPs string   `json:"clientAllowedIPs,omitempty"`
	RemoteSubnets    []string `json:"remoteSubnets,omitempty"`
}

// UpdatePeerRequest contains parameters for updating a peer.
// Signature: nil — сигнатуру пира не трогать; объект — заменить все пять
// полей и профиль целиком (пустые поля объекта стирают старые байты).
type UpdatePeerRequest struct {
	Description string         `json:"description"`
	TunnelIP    string         `json:"tunnelIP"`
	DNS         string         `json:"dns,omitempty"`
	Signature   *PeerSignature `json:"signature,omitempty"`
	// ClientAllowedIPs — строка AllowedIPs в .conf клиента, CIDR через запятую;
	// пусто — весь трафик (#713). RemoteSubnets — сети за клиентом (IPv4 CIDR):
	// allow-ips пира и маршруты на роутере. Оба поля: nil (поле отсутствует
	// или null) — значение пира не менять; ""/[] — очистить (снять все сети).
	ClientAllowedIPs *string   `json:"clientAllowedIPs,omitempty"`
	RemoteSubnets    *[]string `json:"remoteSubnets,omitempty"`
}

// PeerSignature — сигнатура имитации пира: пять пакетов и профиль, по
// которому они сгенерированы ("" — введены руками).
type PeerSignature struct {
	Profile string `json:"profile"`
	I1      string `json:"i1"`
	I2      string `json:"i2"`
	I3      string `json:"i3"`
	I4      string `json:"i4"`
	I5      string `json:"i5"`
}

func (p PeerSignature) packets() signature.GeneratedPackets {
	return signature.GeneratedPackets{I1: p.I1, I2: p.I2, I3: p.I3, I4: p.I4, I5: p.I5}
}

// ErrSignatureTooLarge — суммарная длина строк I1–I5 больше
// signature.MaxSignatureChars.
var ErrSignatureTooLarge = errors.New("сигнатура обфускации слишком длинная")

// ErrInvalidSignatureTag — тег <r>/<rc>/<rd> с аргументом, который нельзя
// отдавать модулю ядра (см. signature.CheckTags).
var ErrInvalidSignatureTag = errors.New("неверный тег в сигнатуре обфускации")

// ErrUnknownSignatureProfile — профиль имитации не из signature.Profiles.
var ErrUnknownSignatureProfile = errors.New("неизвестный профиль сигнатуры")

// ErrSignatureGenerate — генератор сигнатуры отказал при добавлении пира.
// AddPeer фейлится закрыто: пир без имитации выдавать молча нельзя.
var ErrSignatureGenerate = errors.New("сигнатура обфускации не создана")

// ErrUnknownLANSegment — сегмента из LANSegments сервера нет среди бриджей
// роутера (бридж удалён или переименован): ошибка конфигурации сервера.
// segmentRules добавляет имя сегмента; подсказку пересохранить сегменты
// добавляют только пути правки пира.
var ErrUnknownLANSegment = errors.New("LAN-сегмент не найден на роутере")

// TogglePeerRequest contains parameters for enabling/disabling a peer.
type TogglePeerRequest struct {
	PublicKey string `json:"publicKey"`
	Enabled   bool   `json:"enabled"`
}

// ManagedServerStats holds runtime statistics for the managed server.
type ManagedServerStats struct {
	Status string             `json:"status"` // "up" or "down"
	Peers  []ManagedPeerStats `json:"peers"`
}

// ManagedPeerStats holds runtime statistics for a single peer.
type ManagedPeerStats struct {
	PublicKey     string `json:"publicKey"`
	Endpoint      string `json:"endpoint"`
	RxBytes       int64  `json:"rxBytes"`
	TxBytes       int64  `json:"txBytes"`
	LastHandshake string `json:"lastHandshake"`
	Online        bool   `json:"online"`
}

// ManagedServerDescription is the NDMS description for our managed server.
const ManagedServerDescription = "AWGM WG Server"

// PolicyOption is the dropdown-friendly representation of an IP Policy
// profile fetched from the router. Surfaces both the stable id (sent
// to RCI) and the user-facing description.
type PolicyOption struct {
	ID          string `json:"id"`
	Description string `json:"description"`
}

// LANSegmentDTO is the catalog entry for a router LAN bridge segment.
type LANSegmentDTO struct {
	Name   string `json:"name"`
	Label  string `json:"label"`
	Subnet string `json:"subnet"`
}
