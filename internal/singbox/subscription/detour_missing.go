package subscription

import (
	"errors"
	"fmt"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

// DetourMissingError — выхода Target, через который подключается Name, в
// конфигурации нет (восстановленная копия, ручная правка): слот не записан, пока
// он не вернётся или каскад не сменят. Текст видит пользователь — он попадает в
// «последнюю ошибку» подписки, где кода нет.
type DetourMissingError struct {
	Name   string // тег сервера или туннеля; у подписки — её название (nameDetourOwner)
	Target string
	cause  error
}

func (e *DetourMissingError) Error() string {
	return fmt.Sprintf("«%s» подключается через выход «%s», а его больше нет: создайте его снова с тем же именем или выберите другой", e.Name, e.Target)
}

func (e *DetourMissingError) Unwrap() error { return e.cause }

// missingDetour уточняет cause, если проверку остановил detour без цели.
func missingDetour(res orchestrator.ValidationResult, cause error) error {
	for _, e := range res.Errors {
		if e.Kind == "unknown-outbound" && e.DetourOf != "" {
			return &DetourMissingError{Name: e.DetourOf, Target: e.Tag, cause: cause}
		}
	}
	return cause
}

// nameDetourOwner называет вместо сервера подписку, чей это каскад. detour,
// который прислал провайдер, настройками не меняется — о нём прежняя ошибка.
func (s *Service) nameDetourOwner(err error) error {
	var missing *DetourMissingError
	if !errors.As(err, &missing) {
		return err
	}
	for _, sub := range s.store.List() {
		if !strings.HasPrefix(missing.Name, sub.SelectorTag+"-") {
			continue
		}
		if sub.Detour != missing.Target {
			return missing.cause
		}
		return &DetourMissingError{Name: sub.displayName(), Target: missing.Target, cause: missing.cause}
	}
	return err
}

func (s *Subscription) displayName() string {
	if s.Label != "" {
		return s.Label
	}
	return s.SelectorTag
}
