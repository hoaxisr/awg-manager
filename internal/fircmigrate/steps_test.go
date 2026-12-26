package fircmigrate

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/signal"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/testutil"
)

// stepLog — общий журнал событий поддельных зависимостей шагов: по нему видно порядок.
type stepLog struct {
	mu sync.Mutex
	ev []string
}

func (l *stepLog) add(e string) {
	l.mu.Lock()
	l.ev = append(l.ev, e)
	l.mu.Unlock()
}

func (l *stepLog) events() []string {
	l.mu.Lock()
	defer l.mu.Unlock()
	return slices.Clone(l.ev)
}

type fakeOpkg struct {
	log         *stepLog
	removeErr   error
	installErr  error
	downloadErr error
	updateErr   error
	installed   []string
	removed     []string
	downloadDir string
	available   string
	ipk         []byte // содержимое скачанного пакета; nil — мусор "ipk"
	onRemove    func(name string)
}

func (o *fakeOpkg) Update(context.Context) error { o.log.add("opkg update"); return o.updateErr }

func (o *fakeOpkg) Install(_ context.Context, target string) error {
	o.log.add("opkg install " + target)
	o.installed = append(o.installed, target)
	return o.installErr
}

func (o *fakeOpkg) Remove(_ context.Context, name string) error {
	o.log.add("opkg remove " + name)
	if o.onRemove != nil {
		o.onRemove(name)
	}
	o.removed = append(o.removed, name)
	return o.removeErr
}

// Available — версия в фидах; "" — opkg info не сработал, Fetch качает вслепую.
func (o *fakeOpkg) Available(_ context.Context, name string) (string, error) {
	o.log.add("opkg info " + name)
	if o.available == "" {
		return "", errors.New("opkg info: сбой")
	}
	return o.available, nil
}

func (o *fakeOpkg) Download(_ context.Context, name, dir string) (string, string, error) {
	o.log.add("opkg download " + name)
	o.downloadDir = dir
	if o.downloadErr != nil {
		return "", "", o.downloadErr
	}
	p := filepath.Join(dir, name+"_0.7.0_mipsel-3.4.ipk")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return "", "", err
	}
	body := o.ipk
	if body == nil {
		body = []byte("ipk")
	}
	return p, "0.7.0", os.WriteFile(p, body, 0o644)
}

type fakeDaemon struct {
	log     *stepLog
	stopErr error
}

func (d *fakeDaemon) Start(context.Context) error { d.log.add("daemon start"); return nil }
func (d *fakeDaemon) Stop(context.Context) error  { d.log.add("daemon stop"); return d.stopErr }
func (d *fakeDaemon) Running(context.Context) bool {
	return false
}
func (d *fakeDaemon) SetAutostart(bool) error {
	return errors.New("метку ставит шаг, не демон")
}
func (d *fakeDaemon) Autostart() bool { return false }

type fakeAPI struct {
	groups, tunnels int
	err             error
}

func (a fakeAPI) Groups(context.Context) ([]fircpkg.GroupBrief, error) {
	return make([]fircpkg.GroupBrief, a.groups), a.err
}

func (a fakeAPI) Tunnels(context.Context) ([]fircpkg.Tunnel, error) {
	return make([]fircpkg.Tunnel, a.tunnels), a.err
}

type osRig struct {
	t      *testing.T
	root   string
	log    *stepLog
	opkg   *fakeOpkg
	daemon *fakeDaemon
	cfg    OSConfig
	warns  []string
	webui  []bool
}

func newOSRig(t *testing.T) *osRig {
	t.Helper()
	log := &stepLog{}
	rig := &osRig{t: t, root: t.TempDir(), log: log, opkg: &fakeOpkg{log: log}, daemon: &fakeDaemon{log: log}}
	sweepSeen := false
	rig.cfg = OSConfig{
		Root:    rig.root,
		Opkg:    rig.opkg,
		Daemon:  rig.daemon,
		API:     fakeAPI{},
		CheckIP: func(context.Context) error { return nil },
		Run: func(_ context.Context, name string, args ...string) ([]byte, error) {
			if !sweepSeen {
				sweepSeen = true
				log.add("sweep")
			}
			return nil, nil // чистый роутер: читать нечего
		},
		Enable:            func(context.Context) error { log.add("enable"); return nil },
		DisableAndRelease: func(context.Context) error { log.add("disable"); return nil },
		MarkWebUIOff: func(off bool) error {
			log.add("webui-off")
			rig.webui = append(rig.webui, off)
			return nil
		},
		VlessToDirect: func(context.Context) error { log.add("vless-direct"); return nil },
		Warn:          func(msg string) { rig.warns = append(rig.warns, msg) },
	}
	return rig
}

func (r *osRig) steps() Steps { return NewOSSteps(r.cfg) }

func (r *osRig) path(p string) string { return filepath.Join(r.root, p) }

func (r *osRig) write(p, body string) {
	r.t.Helper()
	full := r.path(p)
	if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
		r.t.Fatal(err)
	}
	if err := os.WriteFile(full, []byte(body), 0o644); err != nil {
		r.t.Fatal(err)
	}
}

func (r *osRig) read(p string) string {
	r.t.Helper()
	b, err := os.ReadFile(r.path(p))
	if err != nil {
		r.t.Fatal(err)
	}
	return string(b)
}

func (r *osRig) exists(p string) bool {
	_, err := os.Lstat(r.path(p))
	return err == nil
}

func TestFetch_ReturnsVersionAndKeepsFileInCache(t *testing.T) {
	rig := newOSRig(t)
	rig.write(PkgCacheDir+"/firc_0.6.9_mipsel-3.4.ipk", "old") // прежняя попытка
	version, pkgPath, err := rig.steps().Fetch(context.Background())
	if err != nil {
		t.Fatalf("Fetch: %v", err)
	}
	if version != "0.7.0" {
		t.Errorf("version = %q", version)
	}
	if want := rig.path(PkgCacheDir); rig.opkg.downloadDir != want || filepath.Dir(pkgPath) != want {
		t.Errorf("каталог загрузки %q, файл %q, want в %q", rig.opkg.downloadDir, pkgPath, want)
	}
	if _, err := os.Stat(pkgPath); err != nil {
		t.Errorf("файл пакета не остался в кэше: %v", err)
	}
	if rig.exists(PkgCacheDir + "/firc_0.6.9_mipsel-3.4.ipk") {
		t.Error("файл прежней попытки остался в кэше")
	}
	if ev := rig.log.events(); !slices.Equal(ev, []string{"opkg update", "opkg info firc", "opkg download firc"}) {
		t.Errorf("события %v", ev)
	}
}

// M-4: в репозитории версия ниже минимальной — пакет не качается: иначе .ipk
// ложился бы на флеш на каждой ступени лестницы. Отказ по версии — за Runner.
func TestFetch_OldVersionInRepoNotDownloaded(t *testing.T) {
	rig := newOSRig(t)
	rig.opkg.available = "0.0.1"
	version, pkgPath, err := rig.steps().Fetch(context.Background())
	if err != nil || version != "0.0.1" || pkgPath != "" {
		t.Fatalf("Fetch = %q, %q, %v", version, pkgPath, err)
	}
	if ev := rig.log.events(); !slices.Equal(ev, []string{"opkg update", "opkg info firc"}) {
		t.Errorf("события %v", ev)
	}

	t.Run("SupportedIsDownloaded", func(t *testing.T) {
		rig := newOSRig(t)
		rig.opkg.available = fircpkg.MinVersion
		if _, pkgPath, err := rig.steps().Fetch(context.Background()); err != nil || pkgPath == "" {
			t.Fatalf("Fetch = %q, %v", pkgPath, err)
		}
	})
}

func TestFetch_UpdateFailureIsNotFatalButNamedOnDownloadFailure(t *testing.T) {
	rig := newOSRig(t)
	rig.opkg.updateErr = errors.New("no wan")
	if _, _, err := rig.steps().Fetch(context.Background()); err != nil {
		t.Fatalf("сбой opkg update при удачной загрузке: %v", err)
	}
	rig.opkg.downloadErr = errors.New("404")
	_, _, err := rig.steps().Fetch(context.Background())
	if err == nil || !strings.Contains(err.Error(), "no wan") || !strings.Contains(err.Error(), "404") {
		t.Errorf("err = %v, want обе причины", err)
	}
}

// Сырой вывод opkg (~1 КБ по всем фидам) во вкладку не идёт: в ошибке —
// первые строки причин download и update не длиннее 200 символов, целиком —
// в журнал приложения.
func TestFetch_FailureReasonIsShortFullOutputLogged(t *testing.T) {
	rig := newOSRig(t)
	feeds := strings.Repeat(" * opkg_download: Failed to download http://repo/feed/Packages.gz, wget returned 4.\n", 12)
	rig.opkg.downloadErr = errors.New("opkg download firc: exit status 255: Collected errors:\n" + feeds)
	rig.opkg.updateErr = errors.New("opkg update: exit status 1: Collected errors:\n" + feeds)
	_, _, err := rig.steps().Fetch(context.Background())
	if err == nil {
		t.Fatal("want error")
	}
	msg := err.Error()
	if n := len([]rune(msg)); n > 200 || strings.Contains(msg, "\n") {
		t.Errorf("причина %d символов, многострочная: %q", n, msg)
	}
	if !strings.Contains(msg, "opkg download firc: exit status 255") || !strings.Contains(msg, "opkg update") {
		t.Errorf("причина без первых строк: %q", msg)
	}
	if len(rig.warns) != 1 || !strings.Contains(rig.warns[0], feeds) {
		t.Errorf("полный вывод не в журнале: %q", rig.warns)
	}
}

func seedLegacyConfig(rig *osRig) {
	rig.write(LiveDir+"/groups.yaml", "groups: []\n")
	rig.write(LiveDir+"/tunnels.yaml", "tunnels: []\n")
	rig.write(LiveDir+"/firc.conf", "app: {}\n")
	rig.write(LiveDir+"/awgm-ext.json", "{}")
	rig.write(LiveDir+"/snapshots/1/groups.yaml", "snap")
	rig.write(hwidPath, "HWID-1")
}

func TestCopy_WholeDirHwidManifest_Mode0700(t *testing.T) {
	rig := newOSRig(t)
	seedLegacyConfig(rig)
	m := Manifest{Version: "0.7.0", WasEnabled: true, Report: Report{LostGlobal: true}}
	if err := rig.steps().Copy(context.Background(), testStamp, m); err != nil {
		t.Fatalf("Copy: %v", err)
	}
	base := filepath.Join(CopiesDir, testStamp)
	for _, f := range []string{"groups.yaml", "tunnels.yaml", "firc.conf", "awgm-ext.json", "snapshots/1/groups.yaml"} {
		if got, want := rig.read(base+"/firc/"+f), rig.read(LiveDir+"/"+f); got != want {
			t.Errorf("%s в копии = %q, want %q", f, got, want)
		}
	}
	if got := rig.read(base + "/hwid"); got != "HWID-1" {
		t.Errorf("hwid в копии = %q", got)
	}
	var got Manifest
	if err := json.Unmarshal([]byte(rig.read(base+"/manifest.json")), &got); err != nil {
		t.Fatal(err)
	}
	if got.Version != "0.7.0" || !got.WasEnabled || !got.Report.LostGlobal {
		t.Errorf("manifest = %+v", got)
	}
	st, err := os.Stat(rig.path(base))
	if err != nil {
		t.Fatal(err)
	}
	if st.Mode().Perm() != 0o700 {
		t.Errorf("режим копии %o, want 700", st.Mode().Perm())
	}
	if CopyConfigDir(rig.root, testStamp) != rig.path(base+"/firc") {
		t.Errorf("CopyConfigDir = %q", CopyConfigDir(rig.root, testStamp))
	}
}

func TestCopy_FailureLeavesNoPartialDir(t *testing.T) {
	rig := newOSRig(t)
	seedLegacyConfig(rig)
	// hwid — каталог: прочитать его как файл нельзя, копия падает посередине.
	if err := os.Remove(rig.path(hwidPath)); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(rig.path(hwidPath), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := rig.steps().Copy(context.Background(), testStamp, Manifest{}); err == nil {
		t.Fatal("Copy без ошибки")
	}
	entries, err := os.ReadDir(rig.path(CopiesDir))
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		t.Fatal(err)
	}
	if len(entries) != 0 {
		t.Errorf("после сбоя в каталоге копий осталось %v", entries)
	}
}

func TestReadLegacy_ReadsFilesMissingIsNil(t *testing.T) {
	rig := newOSRig(t)
	rig.write(LiveDir+"/groups.yaml", "g")
	rig.write(LiveDir+"/awgm-ext.json", "e")
	leg, err := ReadLegacy(rig.path(LiveDir))
	if err != nil {
		t.Fatal(err)
	}
	if string(leg.Groups) != "g" || string(leg.Ext) != "e" || leg.Tunnels != nil || leg.Conf != nil {
		t.Errorf("legacy = %+v", leg)
	}
}

// legacyLeftovers — остатки прежнего рантайма из п. 7.2 и п. 8 спеки.
var legacyLeftovers = []string{
	LiveDir + "/SHA256SUMS",
	LiveDir + "/.awgm-disabled",
	LiveDir + "/awgm-ext.json",
	LiveDir + "/awgm-ext.json.bak",
	LiveDir + "/awgm-pool-subnets.json",
	LiveDir + "/.awgm-uplink-inbounds.json",
	LiveDir + "/recovery-state.json",
	LiveDir + "/recovery-state.json.tmp",
	LiveDir + "/migration-journal.json",
	LiveDir + "/snapshots/1/groups.yaml",
	LiveDir + "/sr-tx/tx1.json",
	LiveDir + "/firc-config-20260101.tar",
	"/opt/var/lib/firc/lists/a.lst",
	"/opt/sbin/fircd",
	"/opt/sbin/tunvless",
}

func cutoverConverted() Converted {
	return Converted{Groups: []byte("groups: [new]\n"), Tunnels: []byte("tunnels: [new]\n"), Conf: []byte("app: {new: true}\n")}
}

func seedCutover(rig *osRig) {
	seedLegacyConfig(rig)
	rig.write("/opt/lib/opkg/info/awgm-route.list", "/opt/sbin/fircd\n")
	rig.write(filepath.Join(CopiesDir, testStamp, "hwid"), "HWID-COPY")
	for _, p := range legacyLeftovers {
		rig.write(p, "x")
	}
	if err := os.MkdirAll(rig.path("/opt/bin"), 0o755); err != nil {
		rig.t.Fatal(err)
	}
	if err := os.Symlink("/opt/sbin/fircd", rig.path("/opt/bin/fircd")); err != nil {
		rig.t.Fatal(err)
	}
}

func TestCutover_Order(t *testing.T) {
	rig := newOSRig(t)
	seedCutover(rig)
	rig.opkg.onRemove = func(string) {
		// prerm прежнего пакета удаляет hwid
		_ = os.Remove(rig.path(hwidPath))
		if rig.read(LiveDir+"/groups.yaml") != "groups: []\n" {
			t.Error("файлы записаны до opkg remove")
		}
	}
	rig.cfg.MarkWebUIOff = func(off bool) error {
		rig.log.add("webui-off")
		if rig.exists("/opt/sbin/fircd") || rig.exists(LiveDir+"/awgm-ext.json") {
			t.Error("отметка веб-интерфейса до удаления остатков")
		}
		if rig.read(LiveDir+"/groups.yaml") != "groups: []\n" {
			t.Error("файлы записаны до отметки веб-интерфейса")
		}
		return nil
	}
	rig.cfg.VlessToDirect = func(context.Context) error {
		rig.log.add("vless-direct")
		if !rig.exists(fircpkg.FlagPath) || rig.read(hwidPath) != "HWID-COPY" {
			t.Error("VLESS переведён до записи файлов, hwid и метки")
		}
		return nil
	}
	c := cutoverConverted()
	steps := rig.steps().(osSteps)
	steps.write = func(path string, data []byte, perm os.FileMode) error {
		rig.log.add("write " + filepath.Base(path))
		return storage.AtomicWritePerm(path, data, perm)
	}
	if err := steps.Cutover(context.Background(), testStamp, c); err != nil {
		t.Fatalf("Cutover: %v", err)
	}
	want := []string{"daemon stop", "sweep", "opkg remove awgm-route", "webui-off",
		"write groups.yaml", "write tunnels.yaml", "write firc.conf", "write hwid", "write disabled", "vless-direct"}
	if ev := rig.log.events(); !slices.Equal(ev, want) {
		t.Errorf("события %v, want %v", ev, want)
	}
	for name, body := range map[string][]byte{"groups.yaml": c.Groups, "tunnels.yaml": c.Tunnels, "firc.conf": c.Conf} {
		p := LiveDir + "/" + name
		if got := rig.read(p); got != string(body) {
			t.Errorf("%s = %q, want %q", name, got, body)
		}
		st, err := os.Stat(rig.path(p))
		if err != nil {
			t.Fatal(err)
		}
		if st.Mode().Perm() != 0o600 {
			t.Errorf("%s режим %o, want 600", name, st.Mode().Perm())
		}
	}
	if got := rig.read(hwidPath); got != "HWID-COPY" {
		t.Errorf("hwid = %q, want из копии", got)
	}
	if !rig.exists(fircpkg.FlagPath) {
		t.Error("метки disabled нет: postinst пакета поднял бы демон")
	}
}

func TestCutover_NilFileIsNotWritten(t *testing.T) {
	rig := newOSRig(t)
	seedCutover(rig)
	c := cutoverConverted()
	c.Tunnels = nil
	if err := rig.steps().Cutover(context.Background(), testStamp, c); err != nil {
		t.Fatalf("Cutover: %v", err)
	}
	if got := rig.read(LiveDir + "/tunnels.yaml"); got != "tunnels: []\n" {
		t.Errorf("tunnels.yaml = %q, want нетронутый", got)
	}
}

func TestCutover_RemovesLegacyLeftoverFiles(t *testing.T) {
	rig := newOSRig(t)
	seedCutover(rig)
	rig.write("/opt/etc/firc/custom.txt", "чужой файл")
	if err := rig.steps().Cutover(context.Background(), testStamp, cutoverConverted()); err != nil {
		t.Fatalf("Cutover: %v", err)
	}
	for _, p := range append(slices.Clone(legacyLeftovers), "/opt/bin/fircd", LiveDir+"/snapshots", LiveDir+"/sr-tx", "/opt/var/lib/firc/lists") {
		if rig.exists(p) {
			t.Errorf("остаток %s не удалён", p)
		}
	}
	if !rig.exists("/opt/etc/firc/custom.txt") {
		t.Error("удалён файл, которого нет в списке остатков")
	}
}

func TestCutover_KeepsRegularFircdBinary(t *testing.T) {
	rig := newOSRig(t)
	seedLegacyConfig(rig)
	rig.write("/opt/bin/fircd", "elf")
	if err := rig.steps().Cutover(context.Background(), testStamp, cutoverConverted()); err != nil {
		t.Fatalf("Cutover: %v", err)
	}
	if !rig.exists("/opt/bin/fircd") {
		t.Error("удалён /opt/bin/fircd-файл: так бинарь кладёт пакет firc")
	}
}

func TestCutover_RemovesEveryInstalledLegacyPackage(t *testing.T) {
	rig := newOSRig(t)
	seedLegacyConfig(rig)
	rig.write("/opt/lib/opkg/info/awgm-route.list", "")
	rig.write("/opt/lib/opkg/info/awg-firc-runtime.list", "")
	if err := rig.steps().Cutover(context.Background(), testStamp, cutoverConverted()); err != nil {
		t.Fatalf("Cutover: %v", err)
	}
	if !slices.Equal(rig.opkg.removed, []string{"awgm-route", "awg-firc-runtime"}) {
		t.Errorf("opkg remove %v", rig.opkg.removed)
	}
}

func TestCutover_RepeatAfterPartialRun(t *testing.T) {
	rig := newOSRig(t)
	// Пакет уже снят, остатки частично убраны, копия на месте.
	rig.write(LiveDir+"/groups.yaml", "groups: [new]\n")
	rig.write(LiveDir+"/SHA256SUMS", "x")
	rig.write(filepath.Join(CopiesDir, testStamp, "hwid"), "HWID-COPY")
	if err := rig.steps().Cutover(context.Background(), testStamp, cutoverConverted()); err != nil {
		t.Fatalf("повтор Cutover: %v", err)
	}
	if len(rig.opkg.removed) != 0 {
		t.Errorf("opkg remove %v при уже снятом пакете", rig.opkg.removed)
	}
	if rig.exists(LiveDir+"/SHA256SUMS") || !rig.exists(fircpkg.FlagPath) || rig.read(hwidPath) != "HWID-COPY" {
		t.Error("повтор не доделал шаг")
	}
}

func TestCutover_StopFailureStopsBeforeAnyChange(t *testing.T) {
	rig := newOSRig(t)
	seedCutover(rig)
	rig.daemon.stopErr = errors.New("stuck")
	if err := rig.steps().Cutover(context.Background(), testStamp, cutoverConverted()); err == nil {
		t.Fatal("Cutover без ошибки")
	}
	if ev := rig.log.events(); !slices.Equal(ev, []string{"daemon stop"}) {
		t.Errorf("события %v", ev)
	}
}

func TestCutover_MarksWebUIOffByPanel(t *testing.T) {
	rig := newOSRig(t)
	seedCutover(rig)
	if err := rig.steps().Cutover(context.Background(), testStamp, cutoverConverted()); err != nil {
		t.Fatalf("Cutover: %v", err)
	}
	if !slices.Equal(rig.webui, []bool{true}) {
		t.Errorf("markWebUIOff = %v, want [true]", rig.webui)
	}
}

func TestCutover_VlessToDirectFailureOnlyWarns(t *testing.T) {
	rig := newOSRig(t)
	seedCutover(rig)
	rig.cfg.VlessToDirect = func(context.Context) error { return errors.New("ingress busy") }
	if err := rig.steps().Cutover(context.Background(), testStamp, cutoverConverted()); err != nil {
		t.Fatalf("сбой смены режима VLESS валит переезд: %v", err)
	}
	if len(rig.warns) != 1 || !strings.Contains(rig.warns[0], "ingress busy") {
		t.Errorf("warns = %v", rig.warns)
	}
}

// I-3: отказ ip6tables (роутер без IPv6) — предупреждение, cutover идёт дальше.
func TestCutover_Ip6tablesFailureOnlyWarns(t *testing.T) {
	rig := newOSRig(t)
	seedCutover(rig)
	rig.write("/opt/sbin/ip6tables", "")
	rig.cfg.Run = func(_ context.Context, name string, args ...string) ([]byte, error) {
		if strings.HasSuffix(name, "ip6tables") {
			return []byte("ip6tables v1.4.21: can't initialize ip6tables table `filter': Permission denied (you must be root)"), errors.New("exit status 3")
		}
		return nil, nil
	}
	if err := rig.steps().Cutover(context.Background(), testStamp, cutoverConverted()); err != nil {
		t.Fatalf("отказ ip6tables валит cutover: %v", err)
	}
	if len(rig.warns) == 0 || !strings.Contains(rig.warns[0], "ip6tables") {
		t.Errorf("warns = %v", rig.warns)
	}

	// N-5: ядро без IPv6 — не отказ: ни сбоя, ни предупреждения.
	t.Run("NoIPv6", func(t *testing.T) {
		rig := newOSRig(t)
		seedCutover(rig)
		rig.write("/opt/sbin/ip6tables", "")
		rig.cfg.Run = func(_ context.Context, name string, args ...string) ([]byte, error) {
			if strings.HasSuffix(name, "ip6tables") {
				return []byte("ip6tables v1.4.21: can't initialize ip6tables table `filter': Address family not supported by protocol"), errors.New("exit status 3")
			}
			return nil, nil
		}
		if err := rig.steps().Cutover(context.Background(), testStamp, cutoverConverted()); err != nil {
			t.Fatalf("Cutover: %v", err)
		}
		if len(rig.warns) != 0 {
			t.Errorf("warns = %v", rig.warns)
		}
	})
}

// ipkBytes — пакет opkg: tar.gz с control.tar.gz, в нём ./control.
func ipkBytes(t *testing.T, version string) []byte {
	t.Helper()
	tgz := func(name string, body []byte) []byte {
		var buf bytes.Buffer
		gz := gzip.NewWriter(&buf)
		tw := tar.NewWriter(gz)
		if err := tw.WriteHeader(&tar.Header{Name: name, Mode: 0o644, Size: int64(len(body))}); err != nil {
			t.Fatal(err)
		}
		if _, err := tw.Write(body); err != nil {
			t.Fatal(err)
		}
		if err := tw.Close(); err != nil {
			t.Fatal(err)
		}
		if err := gz.Close(); err != nil {
			t.Fatal(err)
		}
		return buf.Bytes()
	}
	return tgz("./control.tar.gz", tgz("./control", []byte("Package: firc\nVersion: "+version+"\n")))
}

// Раунд 3 (I-1): пакета firc нет, файлы прежнего рантайма лежат (его сняла
// прежняя панель) — состояние legacy, и их доводит обычный переезд: данные
// awgm-ext.json перенесены, веб-интерфейс выключен. Шаги прежнего рантайма
// без него ничего не делают: opkg remove не зовётся, стоп демона без скрипта —
// пустой (TestInitDaemon_Stop «no script, nothing running»).
func TestMigration_LeftoverFilesWithoutRuntime(t *testing.T) {
	rig := newOSRig(t)
	for _, f := range legacyConfigFiles {
		rig.write(LiveDir+"/"+f, readFile(t, "testdata/legacy/"+f))
	}
	if info, err := fircpkg.NewDetector(rig.root).Detect(); err != nil || info.State != fircpkg.StateLegacy {
		t.Fatalf("Detect = %+v, %v; want legacy", info, err)
	}
	conv, _ := mustConvert(t, readLegacyDir(t, "testdata/legacy"))
	rig.cfg.API = fakeAPI{groups: conv.GroupCount, tunnels: conv.TunnelCount}
	rig.opkg.ipk = ipkBytes(t, "0.7.0")
	r := NewRunner(Deps{
		JournalPath: rig.path("/opt/etc/awg-manager/firc-migration.json"),
		Read: func(dir string) (Legacy, error) {
			l, err := ReadLegacy(dir)
			l.ServerIface = goldenServers
			return l, err
		},
		LiveDir:    rig.path(LiveDir),
		CopyDir:    func(s string) string { return CopyConfigDir(rig.root, s) },
		Steps:      NewOSSteps(rig.cfg),
		WasEnabled: func() bool { return true },
		Supported:  func(string) (string, bool) { return "", true },
		TryLock:    func() (func(), bool) { return func() {}, true },
	})
	if err := r.Attempt(context.Background()); err != nil {
		t.Fatalf("Attempt: %v", err)
	}
	if j := r.Journal(); j.Phase != PhaseDone {
		t.Fatalf("журнал %+v", j)
	}
	for _, name := range []string{"groups.yaml", "tunnels.yaml", "firc.conf"} {
		got, want := []byte(rig.read(LiveDir+"/"+name)), []byte(readFile(t, "testdata/want/"+name))
		if g, w := normYAML(t, name, got), normYAML(t, name, want); g != w {
			t.Errorf("%s:\n--- got\n%s\n--- want\n%s", name, g, w)
		}
	}
	if len(rig.opkg.removed) != 0 {
		t.Errorf("opkg remove без прежнего пакета: %v", rig.opkg.removed)
	}
}

func TestInstall_FromFetchedFileNoNetwork(t *testing.T) {
	rig := newOSRig(t)
	rig.write(PkgCacheDir+"/firc_0.7.0_mipsel-3.4.ipk", string(ipkBytes(t, "0.7.0")))
	pkg := rig.path(PkgCacheDir + "/firc_0.7.0_mipsel-3.4.ipk")
	if err := rig.steps().Install(context.Background(), pkg); err != nil {
		t.Fatalf("Install: %v", err)
	}
	if ev := rig.log.events(); !slices.Equal(ev, []string{"opkg install " + pkg}) {
		t.Errorf("события %v, want только opkg install файла", ev)
	}

	// I-6: файла нет или он пустой/битый после обрыва питания — Runner
	// перекачает; opkg install такого файла не зовётся.
	for name, body := range map[string]*string{"MissingFile": nil, "EmptyFile": new(string), "Garbage": ptr("ipk")} {
		t.Run(name, func(t *testing.T) {
			rig := newOSRig(t)
			pkg := rig.path(PkgCacheDir + "/firc_0.7.0_mipsel-3.4.ipk")
			if body != nil {
				rig.write(PkgCacheDir+"/firc_0.7.0_mipsel-3.4.ipk", *body)
			}
			if err := rig.steps().Install(context.Background(), pkg); !errors.Is(err, errPackageUnreadable) {
				t.Fatalf("Install = %v, want errPackageUnreadable", err)
			}
			if len(rig.opkg.installed) != 0 {
				t.Errorf("opkg install %v негодного файла", rig.opkg.installed)
			}
		})
	}

	// I-6: firc уже стоит поддерживаемой версии (поставлен руками, пока
	// переезд стоял на install) — шаг пройден, даже без своего файла.
	t.Run("AlreadyInstalled", func(t *testing.T) {
		rig := newOSRig(t)
		rig.write(opkgInfoDir+"/firc.control", "Package: firc\nVersion: "+fircpkg.MinVersion+"\n")
		if err := rig.steps().Install(context.Background(), rig.path(PkgCacheDir+"/gone.ipk")); err != nil {
			t.Fatalf("Install: %v", err)
		}
		if len(rig.opkg.installed) != 0 {
			t.Errorf("opkg install %v поверх стоящего пакета", rig.opkg.installed)
		}
	})
}

func ptr[T any](v T) *T { return &v }

// I-6: скачанный файл и каталог синкаются до записи пути в журнал — иначе
// обрыв питания оставит под этим именем пустой файл (класс F375).
func TestFetch_SyncsPackageAndDir(t *testing.T) {
	rig := newOSRig(t)
	var synced []string
	s := osSteps{c: rig.cfg, write: storage.AtomicWritePerm, fsync: func(p string) error { synced = append(synced, p); return nil }}
	_, pkgPath, err := s.Fetch(context.Background())
	if err != nil {
		t.Fatalf("Fetch: %v", err)
	}
	if want := []string{pkgPath, rig.path(PkgCacheDir)}; !slices.Equal(synced, want) {
		t.Fatalf("fsync %v, want %v", synced, want)
	}
}

func TestEnable_SingboxBusyStaysOff(t *testing.T) {
	for _, tc := range []struct {
		name    string
		err     error
		want    bool
		wantErr bool
	}{
		{"ok", nil, true, false},
		{"singbox", fircpkg.ErrSingboxActive, false, false},
		{"fail", errBoom, false, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			rig := newOSRig(t)
			rig.cfg.Enable = func(context.Context) error { return tc.err }
			got, err := rig.steps().Enable(context.Background())
			if got != tc.want || (err != nil) != tc.wantErr {
				t.Errorf("Enable = (%v, %v), want (%v, err=%v)", got, err, tc.want, tc.wantErr)
			}
		})
	}
}

func TestDisableAndRelease_WritesFlagEvenOnFailure(t *testing.T) {
	rig := newOSRig(t)
	rig.cfg.DisableAndRelease = func(context.Context) error { return errBoom }
	if err := rig.steps().DisableAndRelease(context.Background()); !errors.Is(err, errBoom) {
		t.Errorf("err = %v, want boom", err)
	}
	if !rig.exists(fircpkg.FlagPath) {
		t.Error("метки disabled нет")
	}
}

func TestVerify_CountsMismatchIsError(t *testing.T) {
	for _, tc := range []struct {
		name    string
		api     fakeAPI
		wantErr string
	}{
		{"equal", fakeAPI{groups: 3, tunnels: 2}, ""},
		{"groups", fakeAPI{groups: 2, tunnels: 2}, "2"},
		{"tunnels", fakeAPI{groups: 3, tunnels: 0}, "0"},
		{"down", fakeAPI{err: errors.New("dial unix")}, "dial unix"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			rig := newOSRig(t)
			rig.cfg.API = tc.api
			err := rig.steps().Verify(context.Background(), 3, 2)
			if tc.wantErr == "" {
				if err != nil {
					t.Fatalf("Verify: %v", err)
				}
				return
			}
			if err == nil || !strings.Contains(err.Error(), tc.wantErr) {
				t.Errorf("err = %v, want с %q", err, tc.wantErr)
			}
		})
	}
}

func TestDropCopy_OnlyInsideMigrationDir(t *testing.T) {
	rig := newOSRig(t)
	rig.write(filepath.Join(CopiesDir, testStamp, "firc/groups.yaml"), "x")
	rig.write(filepath.Join(CopiesDir, "."+testStamp+".partial/hwid"), "x")
	rig.write("/opt/etc/awg-manager/settings.json", "{}")
	for _, bad := range []string{"", ".", "..", "../", "a/b", "../awg-manager", testStamp + "/..", "/" + testStamp} {
		if err := rig.steps().DropCopy(bad); err == nil {
			t.Errorf("DropCopy(%q) без ошибки", bad)
		}
	}
	if !rig.exists("/opt/etc/awg-manager/settings.json") || !rig.exists(filepath.Join(CopiesDir, testStamp)) {
		t.Fatal("DropCopy вышел за каталог копий")
	}
	if err := rig.steps().DropCopy(testStamp); err != nil {
		t.Fatalf("DropCopy: %v", err)
	}
	if rig.exists(filepath.Join(CopiesDir, testStamp)) || rig.exists(filepath.Join(CopiesDir, "."+testStamp+".partial")) {
		t.Error("копия не удалена")
	}
	if err := rig.steps().DropCopy(testStamp); err != nil {
		t.Errorf("повтор DropCopy: %v", err)
	}
}

// R3-3: в списке — все готовые копии по порядку штампов; недописанные и
// посторонние записи — нет.
func TestCopies_ListsAllFinished(t *testing.T) {
	rig := newOSRig(t)
	if got, err := rig.steps().Copies(); err != nil || len(got) != 0 {
		t.Fatalf("Copies без каталога = %v, %v", got, err)
	}
	const older = "20261101T000000Z"
	rig.write(filepath.Join(CopiesDir, testStamp, "hwid"), "x")
	rig.write(filepath.Join(CopiesDir, older, "hwid"), "x")
	rig.write(filepath.Join(CopiesDir, ".20261203T000000Z.partial/hwid"), "x")
	rig.write(filepath.Join(CopiesDir, "notes.txt"), "x")
	got, err := rig.steps().Copies()
	if err != nil {
		t.Fatal(err)
	}
	if want := []string{older, testStamp}; !slices.Equal(got, want) {
		t.Errorf("Copies = %v, want %v", got, want)
	}
}

func TestDropPackage_OnlyFromCacheWarnsOnFailure(t *testing.T) {
	rig := newOSRig(t)
	rig.write(PkgCacheDir+"/firc_0.7.0_mipsel-3.4.ipk", "ipk")
	rig.write("/opt/etc/awg-manager/settings.json", "{}")
	steps := rig.steps()
	steps.DropPackage(rig.path(PkgCacheDir + "/firc_0.7.0_mipsel-3.4.ipk"))
	if rig.exists(PkgCacheDir + "/firc_0.7.0_mipsel-3.4.ipk") {
		t.Error("пакет не удалён из кэша")
	}
	steps.DropPackage(rig.path(PkgCacheDir + "/firc_0.7.0_mipsel-3.4.ipk")) // уже нет — не беда
	if len(rig.warns) != 0 {
		t.Errorf("warns = %v", rig.warns)
	}
	steps.DropPackage(rig.path("/opt/etc/awg-manager/settings.json"))
	if !rig.exists("/opt/etc/awg-manager/settings.json") {
		t.Fatal("удалён файл вне кэша пакета")
	}
	// Каталог на месте файла: удалить нельзя — только строка в журнал.
	rig.write(PkgCacheDir+"/dir.ipk/x", "x")
	steps.DropPackage(rig.path(PkgCacheDir + "/dir.ipk"))
	if len(rig.warns) != 2 {
		t.Errorf("warns = %v, want 2 (вне кэша, сбой удаления)", rig.warns)
	}
}

func TestDropPackage_CleanPathAndIpkOnly(t *testing.T) {
	rig := newOSRig(t)
	rig.write(PkgCacheDir+"/notes.txt", "x")
	rig.write(PkgCacheDir+"/firc_0.7.0_mipsel-3.4.ipk", "ipk")
	steps := rig.steps()
	steps.DropPackage(rig.path(PkgCacheDir + "/notes.txt"))
	if !rig.exists(PkgCacheDir + "/notes.txt") {
		t.Error("удалён файл не .ipk")
	}
	steps.DropPackage(rig.path(PkgCacheDir) + "/./sub/../firc_0.7.0_mipsel-3.4.ipk")
	if rig.exists(PkgCacheDir + "/firc_0.7.0_mipsel-3.4.ipk") {
		t.Error("неочищенный путь в кэш не принят")
	}
	if len(rig.warns) != 1 {
		t.Errorf("warns = %v, want 1 (не .ipk)", rig.warns)
	}
}

// Битый ip лечится переустановкой ip-full через opkg с --force-reinstall:
// простой install на «установленном» пакете ничего не делает.
func TestOSSteps_EnsureIPReinstallsIPFull(t *testing.T) {
	rig := newOSRig(t)
	calls := filepath.Join(rig.root, "calls")
	rig.cfg.OpkgBin = filepath.Join(rig.root, "opkg")
	if err := os.WriteFile(rig.cfg.OpkgBin, []byte("#!/bin/sh\necho \"$*\" >> "+calls+"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	rig.cfg.CheckIP = func(context.Context) error {
		if _, err := os.Stat(calls); err != nil {
			return errors.New("busybox")
		}
		return nil
	}
	if err := rig.steps().EnsureIP(context.Background()); err != nil {
		t.Fatalf("EnsureIP = %v", err)
	}
	if got, _ := os.ReadFile(calls); string(got) != "install --force-reinstall ip-full\n" {
		t.Errorf("команда = %q", got)
	}
}

// Переустановка, прерванная сроком шага, успевает записать базу opkg.
func TestOSSteps_EnsureIPInterruptedWritesStatus(t *testing.T) {
	// Прогон из фона оболочки наследует игнорирование SIGINT, а sh такой сигнал
	// перехватить не может. Notify возвращает потомкам действие по умолчанию.
	sig := make(chan os.Signal, 1)
	signal.Notify(sig, os.Interrupt)
	defer signal.Stop(sig)

	rig := newOSRig(t)
	ready, status := filepath.Join(rig.root, "ready"), filepath.Join(rig.root, "status")
	rig.cfg.OpkgBin = filepath.Join(rig.root, "opkg")
	script := "#!/bin/sh\ntrap 'echo saved > " + status + "; exit 130' INT\n: > " + ready + "\nwhile :; do sleep 0.05; done\n"
	if err := os.WriteFile(rig.cfg.OpkgBin, []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	rig.cfg.CheckIP = func(context.Context) error { return errors.New("busybox") }
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	done := make(chan error, 1)
	go func() { done <- rig.steps().EnsureIP(ctx) }()
	testutil.WaitFor(t, func() bool { _, err := os.Stat(ready); return err == nil }, "opkg не запустился")
	cancel()
	if err := <-done; err == nil {
		t.Error("прерванная переустановка сочтена удачной")
	}
	if _, err := os.Stat(status); err != nil {
		t.Errorf("база не записана: %v", err)
	}
}
