package ops

import (
	"context"
	"errors"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/sys/exec"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wg"
)

// === Mock implementations ===
//
// Operators consume NDMS via *query.Queries and *command.Commands directly
// (see operator_os5.go). Tests that don't exercise NDMS paths simply pass
// nil for both — methods that touch NDMS will panic, which is exactly the
// signal we want for tests that claim to be NDMS-free. Tests that DO need
// NDMS behaviour build real Queries/Commands with a FakeGetter (see the
// NewFakeGetter helper in internal/ndms/query).

// MockWGClient for WireGuard operations.
type MockWGClient struct {
	setConfError error
	showError    error
	hasPeer      bool
	endpoint     string                  // адрес пира в ядре
	setConf      func(path string) error // nil — setConfError

	SetConfCalls  []struct{ Iface, Path string }
	SyncConfCalls []struct{ Iface, Path string }
}

func (m *MockWGClient) SyncConf(ctx context.Context, iface, confPath string) error {
	m.SyncConfCalls = append(m.SyncConfCalls, struct{ Iface, Path string }{iface, confPath})
	return m.setConfError
}

func (m *MockWGClient) SetConf(ctx context.Context, iface, confPath string) error {
	m.SetConfCalls = append(m.SetConfCalls, struct{ Iface, Path string }{iface, confPath})
	if m.setConf != nil {
		return m.setConf(confPath)
	}
	return m.setConfError
}

func (m *MockWGClient) Show(ctx context.Context, iface string) (*wg.ShowResult, error) {
	if m.showError != nil {
		return nil, m.showError
	}
	return &wg.ShowResult{HasPeer: m.hasPeer, Endpoint: m.endpoint}, nil
}

func (m *MockWGClient) GetPeerPublicKey(ctx context.Context, iface string) (string, error) {
	if m.hasPeer {
		return "mock-key", nil
	}
	return "", nil
}

// MockBackend for kernel backend operations.
type MockBackend struct {
	running      bool
	pid          int
	startError   error
	stopError    error
	waitReadyErr error

	StartCalls         []string
	StopCalls          []string
	ReplaceCalls       []string
	RecreateCalls      []string
	StopIfPresentCalls []string
}

func (m *MockBackend) Start(ctx context.Context, ifaceName string) error {
	m.StartCalls = append(m.StartCalls, ifaceName)
	if m.startError == nil {
		m.running = true
		m.pid = 12345
	}
	return m.startError
}

func (m *MockBackend) Stop(ctx context.Context, ifaceName string) error {
	m.StopCalls = append(m.StopCalls, ifaceName)
	m.running = false
	m.pid = 0
	return m.stopError
}

func (m *MockBackend) IsRunning(ctx context.Context, ifaceName string) (bool, int) {
	return m.running, m.pid
}

func (m *MockBackend) WaitReady(ctx context.Context, ifaceName string, timeout time.Duration) error {
	return m.waitReadyErr
}

func (m *MockBackend) ReplaceWithTun(ctx context.Context, ifaceName string) error {
	m.ReplaceCalls = append(m.ReplaceCalls, ifaceName)
	m.running = false
	m.pid = 0
	return nil
}

func (m *MockBackend) Recreate(ctx context.Context, ifaceName string) error {
	m.RecreateCalls = append(m.RecreateCalls, ifaceName)
	if m.startError == nil {
		m.running = true
		m.pid = 12345
	}
	return m.startError
}

func (m *MockBackend) StopIfPresent(ctx context.Context, ifaceName string) error {
	m.StopIfPresentCalls = append(m.StopIfPresentCalls, ifaceName)
	if !m.running {
		return nil
	}
	return m.Stop(ctx, ifaceName)
}

// MockFirewall for firewall operations.
type MockFirewall struct {
	addError    error
	removeError error
	hasRules    bool

	AddCalls    []string
	RemoveCalls []string
}

func (m *MockFirewall) AddRules(ctx context.Context, iface string) error {
	m.AddCalls = append(m.AddCalls, iface)
	return m.addError
}

func (m *MockFirewall) RemoveRules(ctx context.Context, iface string) error {
	m.RemoveCalls = append(m.RemoveCalls, iface)
	return m.removeError
}

func (m *MockFirewall) HasRules(ctx context.Context, iface string) bool {
	return m.hasRules
}

// === Test helpers ===

// mockIPRun is a no-op ip command runner for tests.
func mockIPRun(_ context.Context, _ string, _ ...string) (*exec.Result, error) {
	return &exec.Result{}, nil
}

// ipRunRecorder records ip command calls for assertion; calls whose argv contains
// failOn (non-empty) fail with a fixed RTNETLINK error.
type ipRunRecorder struct {
	Calls  []string
	failOn string
	// failErr — текст отказа; пусто = «нет такого маршрута» (ответ ip(8) на
	// снятие того, чего нет).
	failErr string
	// stdout — вывод команд, чей argv содержит ключ.
	stdout map[string]string
}

func (r *ipRunRecorder) run(_ context.Context, name string, args ...string) (*exec.Result, error) {
	call := name + " " + strings.Join(args, " ")
	r.Calls = append(r.Calls, call)
	if r.failOn != "" && strings.Contains(call, r.failOn) {
		if r.failErr != "" {
			return &exec.Result{}, errors.New(r.failErr)
		}
		// Как у живого exec.Run: причина в stderr, в ошибке — только код.
		return &exec.Result{ExitCode: 2, Stderr: "RTNETLINK answers: No such process"}, errors.New("exit status 2")
	}
	for k, out := range r.stdout {
		if strings.Contains(call, k) {
			return &exec.Result{Stdout: out}, nil
		}
	}
	return &exec.Result{}, nil
}

// recAppLog — фейк logging.AppLogger: level|action|target|message.
type recAppLog struct{ entries []string }

func (r *recAppLog) AppLog(level logging.Level, _, _, action, target, message string) {
	r.entries = append(r.entries, string(level)+"|"+action+"|"+target+"|"+message)
}
