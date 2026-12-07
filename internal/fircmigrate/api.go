package fircmigrate

import (
	"context"
	"time"
)

// Phase — шаг переезда AWGM Route на пакет firc (спека п. 7.1).
type Phase string

const (
	PhasePlan    Phase = "plan"
	PhaseFetch   Phase = "fetch"
	PhaseCopy    Phase = "copy"
	PhaseCutover Phase = "cutover" // точка невозврата
	PhaseInstall Phase = "install"
	PhaseVerify  Phase = "verify"
	PhaseDone    Phase = "done"
	// PhaseAdopt — AdoptLeftover начал переписывать файлы из копии Stamp:
	// повтор доводит из неё же, живые файлы уже могли поменяться наполовину.
	PhaseAdopt Phase = "adopt"
)

// BeforeCutover — фаза до точки невозврата: прежний рантайм ещё не тронут.
func (p Phase) BeforeCutover() bool {
	return p == PhasePlan || p == PhaseFetch || p == PhaseCopy
}

// Journal — содержимое firc-migration.json.
type Journal struct {
	Phase       Phase     `json:"phase"`
	Stamp       string    `json:"stamp,omitempty"`
	WasEnabled  bool      `json:"wasEnabled"`
	Version     string    `json:"version,omitempty"` // версия скачанного пакета
	PkgPath     string    `json:"pkgPath,omitempty"` // путь к .ipk в кэше, пишется на fetch
	Error       string    `json:"error,omitempty"`
	Attempts    int       `json:"attempts"`
	NextAttempt time.Time `json:"nextAttempt,omitzero"` // omitempty у time.Time не срабатывает
	Report      *Report   `json:"report,omitempty"`
	Dismissed   bool      `json:"dismissed"`
	CopyDeleted bool      `json:"copyDeleted"` // ставит DeleteCopy
}

// Manifest — содержимое manifest.json копии.
type Manifest struct {
	Version    string `json:"version"` // версия пакета, которым переезжаем
	WasEnabled bool   `json:"wasEnabled"`
	Report     Report `json:"report"`
}

// Legacy — прочитанная конфигурация старого рантайма; nil — файла нет.
type Legacy struct {
	Groups, Tunnels, Conf, Ext []byte
	// ServerIface — интерфейсы ядра сервера VPN по id из awgm-ext.json, без повторов.
	ServerIface func(id string) (ifaces []string, ok bool)
	// VlessRouterMode — VLESS-сервер панели выходит «через роутер».
	VlessRouterMode bool
}

// Converted — конфигурация для mt-c; nil — файл не пишется.
type Converted struct {
	Groups, Tunnels, Conf   []byte
	GroupCount, TunnelCount int
}

// Dropped — снятая сущность и причина.
type Dropped struct {
	Name string `json:"name"`
	Why  string `json:"why"`
}

// Report — что перенесётся и что пропадёт.
type Report struct {
	DroppedTunnels            []Dropped `json:"droppedTunnels"`
	DroppedSources            []Dropped `json:"droppedSources"`
	DroppedGroups             []Dropped `json:"droppedGroups"`
	DroppedLists              []Dropped `json:"droppedLists"`
	DroppedUplinks            []Dropped `json:"droppedUplinks"`
	LostGroupChecks           []string  `json:"lostGroupChecks"`
	LostFilterExclude         []string  `json:"lostFilterExclude"`
	LostFilters               []string  `json:"lostFilters"`
	LostProxyGroups           []string  `json:"lostProxyGroups"`
	LinkAdded                 []string  `json:"linkAdded"`
	ServersNotFound           []string  `json:"serversNotFound"`
	LostGlobal                bool      `json:"lostGlobal"`
	LostRouterTraffic         bool      `json:"lostRouterTraffic"`
	GroupsUsingDroppedTunnels []Dropped `json:"groupsUsingDroppedTunnels"`
	ListsConverted            int       `json:"listsConverted"`
	VlessServerToDirect       bool      `json:"vlessServerToDirect"`
}

// Steps — по одному методу на шаг; ядро и ОС — за ним.
type Steps interface {
	Fetch(ctx context.Context) (version, pkgPath string, err error)
	Copy(ctx context.Context, stamp string, m Manifest) error
	// Cutover: stamp — копия, из которой возвращается hwid; метка «выключено» ставится всегда.
	Cutover(ctx context.Context, stamp string, c Converted) error
	// Adopt — файловая часть cutover без прежнего рантайма (его пакет уже снят):
	// остатки, конфигурация, hwid, режим VLESS. Демон и opkg не трогаются.
	Adopt(ctx context.Context, stamp string, c Converted) error
	Install(ctx context.Context, pkgPath string) error
	Enable(ctx context.Context) (enabled bool, err error) // sing-box занят → (false, nil)
	Verify(ctx context.Context, groups, tunnels int) error
	DisableAndRelease(ctx context.Context) error // вызывается под уже взятым локом
	DropCopy(stamp string) error
	// DropPackage удаляет скачанный пакет после done; сбой — только строка в журнал.
	DropPackage(pkgPath string)
}

type Deps struct {
	JournalPath string
	Read        func(dir string) (Legacy, error) // до copy — LiveDir, с copy и дальше — CopyDir(stamp)
	LiveDir     string
	CopyDir     func(stamp string) string
	Steps       Steps
	WasEnabled  func() bool
	Supported   func(version string) (min string, ok bool) // min — для текста «нужна Y»
	TryLock     func() (unlock func(), ok bool)
}
