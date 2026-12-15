package api

import (
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/logging"
	sysfiles "github.com/hoaxisr/awg-manager/internal/sys/files"
	"github.com/hoaxisr/awg-manager/internal/sys/opkg"
	sysports "github.com/hoaxisr/awg-manager/internal/sys/ports"
	"github.com/hoaxisr/awg-manager/internal/sys/procmon"
	"github.com/hoaxisr/awg-manager/internal/sys/services"
)

// SystemToolsHandler exposes Entware file manager, init.d services, opkg, port inspector, and process monitor.
type SystemToolsHandler struct {
	log      *logging.ScopedLogger
	files    *sysfiles.Sandbox
	services *services.Scanner
	opkg     *opkg.Client
	ports    *sysports.Scanner
	procmon  *procmon.Sampler
	bus      *events.Bus
}

func (h *SystemToolsHandler) SetEventBus(bus *events.Bus) {
	h.bus = bus
}

func (h *SystemToolsHandler) emitEvent(action, subject, details string) {
	h.log.Info(action, subject, details)
	if h.bus != nil {
		h.bus.Publish("system:tool-action", map[string]string{
			"type":    "system_tool_action",
			"action":  action,
			"subject": subject,
			"details": details,
		})
	}
}

// emitFailure mirrors emitEvent for a failed action: Warn in the app log and the
// same SSE topic with ok:"false", so the journal never says "done" for a failure.
func (h *SystemToolsHandler) emitFailure(action, subject, errText string) {
	h.log.Warn(action, subject, errText)
	if h.bus != nil {
		h.bus.Publish("system:tool-action", map[string]string{
			"type":    "system_tool_action",
			"action":  action,
			"subject": subject,
			"ok":      "false",
			"error":   errText,
		})
	}
}

// NewSystemToolsHandler creates the handler.
func NewSystemToolsHandler(log logging.AppLogger) *SystemToolsHandler {
	return &SystemToolsHandler{
		log:      logging.NewScopedLogger(log, logging.GroupSystem, logging.SubTools),
		files:    sysfiles.NewSandbox(nil),
		services: services.NewScanner(),
		opkg:     opkg.NewClient(),
		ports:    sysports.NewScanner(),
		procmon:  procmon.NewSampler(),
	}
}
