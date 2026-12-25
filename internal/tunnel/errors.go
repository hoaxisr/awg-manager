package tunnel

import (
	"errors"
	"fmt"
)

// Sentinel errors for tunnel operations.
var (
	// ErrNotFound indicates the tunnel does not exist in storage.
	ErrNotFound = errors.New("tunnel not found")

	// ErrAlreadyExists indicates attempting to create a tunnel that already exists.
	ErrAlreadyExists = errors.New("tunnel already exists")

	// ErrAlreadyRunning indicates attempting to start a tunnel that is already running.
	ErrAlreadyRunning = errors.New("tunnel already running")

	// ErrNotRunning indicates attempting to stop a tunnel that is not running.
	ErrNotRunning = errors.New("tunnel not running")

	// ErrTransitioning indicates the tunnel is currently starting or stopping.
	ErrTransitioning = errors.New("tunnel is transitioning")

	// ErrOperationInProgress indicates another lifecycle operation currently
	// holds the tunnel's execution lock (issue #426). Callers surface it as a
	// retryable 409 instead of queueing behind the lock indefinitely.
	ErrOperationInProgress = errors.New("операция с туннелем уже выполняется — дождитесь завершения предыдущей")

	// ErrParseConf — .conf не разобран: ошибка ввода. Ручки отвечают на неё
	// 400 по errors.Is, а не по тексту обёртки (F666).
	ErrParseConf = errors.New("parse conf")

	// ErrValidateConf — .conf разобран, но параметры AWG отвергнуты.
	ErrValidateConf = errors.New("validate conf")

	// ErrPathSwitchNotRunning — правка меняет путь NativeWG (ASC ↔ awg_proxy),
	// а туннель не работает: смена пути — это Stop+Start, а у туннеля без
	// рукопожатия он мог быть подвешен на WAN-down (F658).
	ErrPathSwitchNotRunning = errors.New("правка меняет путь туннеля (ASC ↔ awg_proxy), а туннель сейчас не подключён — запустите его или дождитесь подключения и повторите")

	// ErrApplyDeferred — правка kernel-туннеля принята, но в ядро не легла: связи
	// нет, и адрес сервера не узнать. Не отказ: запись сохраняют, .conf уже
	// новый, и применит его возобновление туннеля.
	ErrApplyDeferred = errors.New("правка применится, когда появится связь")

	// ErrAddressInUse indicates the tunnel address is already assigned to a system interface.
	ErrAddressInUse = errors.New("address already in use")

	// ErrNotObfuscated indicates the tunnel config is plain WireGuard without AWG obfuscation.
	// The tunnel must be edited to add AWG parameters before it can be started.
	ErrNotObfuscated = errors.New("конфиг не содержит параметров обфускации AWG — добавьте их в настройках туннеля")

	// ErrInterfaceGone — записи интерфейса туннеля нет в свежем списке NDMS:
	// команда `interface X …` по ней создала бы X заново (F546). Текст
	// нейтральный: что делать пользователю, дописывает бэкенд при обёртке.
	ErrInterfaceGone = errors.New("интерфейс туннеля снят в NDMS")
)

// AddressInUseError — адрес пересекается с адресом другого включённого интерфейса.
type AddressInUseError struct {
	Address string
	Iface   string // имя интерфейса: "Wireguard2", "opkgtun13"
	Name    string // описание интерфейса; пусто — не известно
}

func (e *AddressInUseError) Error() string {
	holder := e.Iface
	if e.Name != "" && e.Name != e.Iface {
		holder = fmt.Sprintf("«%s» (%s)", e.Name, e.Iface)
	}
	return fmt.Sprintf("адрес %s пересекается с включённым интерфейсом %s. Смените адрес или выключите один из интерфейсов", e.Address, holder)
}

func (e *AddressInUseError) Is(target error) bool { return target == ErrAddressInUse }

// OpError represents an error that occurred during a tunnel operation.
// It provides context about which operation failed and in which component.
type OpError struct {
	Op        string // Operation: "create", "start", "stop", "delete", "recover"
	TunnelID  string // Tunnel identifier
	Component string // Component: "ndms", "wg", "backend", "firewall", "process"
	Err       error  // Underlying error
}

// Error returns the error message.
func (e *OpError) Error() string {
	if e.Component != "" {
		return fmt.Sprintf("%s %s [%s]: %v", e.Op, e.TunnelID, e.Component, e.Err)
	}
	return fmt.Sprintf("%s %s: %v", e.Op, e.TunnelID, e.Err)
}

// Unwrap returns the underlying error.
func (e *OpError) Unwrap() error {
	return e.Err
}

// Is checks if the error matches a target error.
func (e *OpError) Is(target error) bool {
	return errors.Is(e.Err, target)
}

// NewOpError creates a new OpError.
func NewOpError(op, tunnelID, component string, err error) *OpError {
	return &OpError{
		Op:        op,
		TunnelID:  tunnelID,
		Component: component,
		Err:       err,
	}
}
