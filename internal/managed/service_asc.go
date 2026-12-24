package managed

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"

	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/osdetect"
)

// GetASCParams returns ASC parameters for the managed server's interface.
// Все параметры приходят из NDMS: сигнатуры I1-I5 у сервера нет — она
// принадлежит пиру (CONTEXT.md «Владелец сигнатуры»).
func (s *Service) GetASCParams(ctx context.Context, id string) (json.RawMessage, error) {
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return nil, fmt.Errorf("сервер %s не найден", id)
	}

	return s.queries.WGServers.GetASCParams(ctx, server.InterfaceName, osdetect.AtLeast(5, 1))
}

// SetASCParams sets ASC parameters on the managed server's interface.
// I1-I5 из тела отбрасываются перед отправкой в NDMS и больше нигде не
// сохраняются: сигнатура принадлежит пиру. Применённое записывается в сервер.
func (s *Service) SetASCParams(ctx context.Context, id string, params json.RawMessage) error {
	server, ok := s.settings.GetManagedServerByID(id)
	if !ok {
		return fmt.Errorf("сервер %s не найден", id)
	}
	if err := validateASCParamsRequired(params); err != nil {
		return err
	}

	iface, err := s.requireServer(ctx, server.InterfaceName)
	if err != nil {
		return err
	}
	applied, err := s.applyASCParams(ctx, iface, params)
	if err != nil {
		// ErrASCUnverified отдаём как есть: handler публикует изменение (R44).
		if !s.ascUnverified("set-asc", server.InterfaceName, err) {
			s.appLog.Warn("set-asc", server.InterfaceName, "параметры обфускации не применены: "+err.Error())
		}
		if errors.Is(err, ErrASCNotApplied) || errors.Is(err, ErrASCUnverified) {
			s.resyncASC(ctx, *server)
		}
		return err
	}
	if err := s.storeASC(id, applied); err != nil {
		return fmt.Errorf("параметры обфускации не сохранены: %w", err)
	}

	s.appLog.Full("set-asc", server.InterfaceName, "ASC params updated")
	return nil
}

// resyncASC приводит запись к роутеру, когда исход записи ASC неизвестен или
// она применилась не целиком: прежние параметры восстановили бы сервер молча не
// тем. Роутер не прочитался — поле пустеет («неизвестно»), его дочитает
// MigrateServerASC на следующем старте.
func (s *Service) resyncASC(ctx context.Context, sv storage.ManagedServer) {
	ctx, cancel := detachedCtx(ctx) // запрос мог быть уже отменён — этим сверка и сорвалась
	defer cancel()
	asc, err := s.readServerASC(ctx, sv) // команда записи сбросила кэш rc и при отказе
	if err != nil {
		s.appLog.Warn("set-asc", sv.InterfaceName, "параметры ASC после неудачной записи не прочитаны: "+err.Error())
		asc = nil
	}
	if err := s.storeASC(sv.InterfaceName, asc); err != nil {
		s.appLog.Warn("set-asc", sv.InterfaceName, "прежние параметры ASC остались в записи сервера: "+err.Error())
	}
}

// storeASC записывает параметры обфускации сервера; nil — «неизвестно».
func (s *Service) storeASC(id string, asc json.RawMessage) error {
	return s.settings.UpdateManagedServer(id, func(sv *storage.ManagedServer) error {
		sv.ASC = asc
		return nil
	})
}

// marshalNoEscape marshals v to JSON without HTML escaping (<, >, &).
func marshalNoEscape(v interface{}) (json.RawMessage, error) {
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(v); err != nil {
		return nil, err
	}
	// Encode appends \n, trim it
	b := buf.Bytes()
	if len(b) > 0 && b[len(b)-1] == '\n' {
		b = b[:len(b)-1]
	}
	return b, nil
}
