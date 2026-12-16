package routesmigrate

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// ErrNotPending — переносить нечего: файлов правил нет или выбор уже сделан.
var ErrNotPending = errors.New("перенос правил NDMS не ожидается")

const (
	maxCreateBody = 900 * 1024 // тело создания группы; лимит firc — 1 МиБ
	listInterval  = 86400      // период обновления подписки, с
	ndmsSuffix    = " (NDMS)"
)

var legacyFiles = []string{"dns-routes.json", "static-routes.json"}

// Firc — часть *fircpkg.Client, нужная переносу.
type Firc interface {
	Interfaces(ctx context.Context) ([]fircpkg.Iface, error)
	Groups(ctx context.Context) ([]fircpkg.GroupBrief, error)
	CreateGroup(ctx context.Context, g fircpkg.NewGroup) (string, error)
	AddGroupRuleNoSave(ctx context.Context, groupID string, rule fircpkg.NewRule) error
	SaveConfig(ctx context.Context) error
	DeleteGroup(ctx context.Context, groupID string) error
}

// NDMS снимает объекты правила в NDMS. Объектов у правила несколько, поэтому
// removedAny сообщает, мог ли до ошибки быть снят ХОТЯ БЫ ОДИН объект
// роутера (исход неизвестен — тоже да): при removedAny правило в NDMS могло
// стать неполным, и группу firc откатывать нельзя.
type NDMS interface {
	// RemoveDNSList — object-group'ы <slug>_pN и их dns-proxy route.
	RemoveDNSList(ctx context.Context, slug string) (removedAny bool, err error)
	// RemoveStaticList — маршруты подсетей (CIDR без «!комментария») на
	// интерфейс ndmsName.
	RemoveStaticList(ctx context.Context, ndmsName string, subnets []string) (removedAny bool, err error)
}

// Settings — часть *storage.SettingsStore, нужная переносу.
type Settings interface {
	Get() (*storage.Settings, error)
	Update(mut func(*storage.Settings) error) error
}

// Runner переносит правила NDMS в группы firc или фиксирует отказ.
type Runner struct {
	dataDir  string
	firc     Firc
	ndms     NDMS
	names    NameSource
	settings Settings
	fetch    func(ctx context.Context, url string) ([]byte, error)

	mu sync.Mutex // Run/Decline: второй вызов видит итог первого
}

// NewRunner собирает исполнитель; dataDir — каталог dns-routes.json и
// static-routes.json.
func NewRunner(dataDir string, firc Firc, ndms NDMS, names NameSource, settings Settings) *Runner {
	return &Runner{dataDir: dataDir, firc: firc, ndms: ndms, names: names, settings: settings, fetch: httpFetch}
}

// legacyRule — правило NDMS и то, по чему снимаются его объекты.
type legacyRule struct {
	plan     Plan
	slug     string // dns: основа имён object-group
	tunnelID string // static: туннель маршрутов
}

func (r *Runner) loadRules() ([]legacyRule, error) {
	dns, static, err := LoadLegacy(r.dataDir)
	if err != nil {
		return nil, err
	}
	out := make([]legacyRule, 0, len(dns)+len(static))
	for _, l := range dns {
		slug := l.GroupSlug
		if slug == "" {
			slug = groupSlug(l.ID, l.Name)
		}
		out = append(out, legacyRule{plan: PlanDNS(l), slug: slug})
	}
	for _, l := range static {
		out = append(out, legacyRule{plan: PlanStatic(l), tunnelID: l.TunnelID})
	}
	return out, nil
}

// Pending — есть правила для переноса и выбор ещё не сделан. Нечитаемые
// настройки или файлы правил — не ожидается.
func (r *Runner) Pending() bool {
	ok, err := r.pending()
	return ok && err == nil
}

// pending — Pending с ошибкой чтения: Run и Decline отдают её как есть, а не
// как ErrNotPending.
func (r *Runner) pending() (bool, error) {
	s, err := r.settings.Get()
	if err != nil {
		return false, fmt.Errorf("настройки: %w", err)
	}
	if s.RoutesMigrationOffered {
		return false, nil
	}
	dns, static, err := LoadLegacy(r.dataDir)
	if err != nil {
		return false, err
	}
	return len(dns)+len(static) > 0, nil
}

// checkPending — ошибка чтения или ErrNotPending, если переносить нечего.
func (r *Runner) checkPending() error {
	ok, err := r.pending()
	if err != nil {
		return err
	}
	if !ok {
		return ErrNotPending
	}
	return nil
}

// Preview — прогноз по каждому правилу без изменений. Недоступный демон firc
// не ошибка: прогноз строится без его списков выходов и групп (окно
// показывается и до установки AWGM Route).
func (r *Runner) Preview(ctx context.Context) ([]RuleResult, error) {
	rules, err := r.loadRules()
	if err != nil {
		return nil, err
	}
	live, _ := r.firc.Interfaces(ctx)
	groups, _ := r.firc.Groups(ctx)
	taken := groupNames(groups)
	out := make([]RuleResult, 0, len(rules))
	for _, ru := range rules {
		res, names := r.assess(ctx, ru, live, taken)
		if len(names) > 0 {
			if _, _, err := r.ndmsRemover(ctx, ru); err != nil {
				res.Reason = err.Error() + ": правило осталось в NDMS"
				res.GroupName = ""
			}
		}
		if res.GroupName != "" {
			taken[res.GroupName] = true
		}
		out = append(out, res)
	}
	return out, nil
}

// Run переносит правила. Ошибка до первого правила (файлы, демон firc) —
// ничего не изменено. Отказ на правиле оставляет его в NDMS (причина в
// отчёте), остальные продолжаются. При ошибке завершения (отчёт, флаг)
// Report всё равно действителен: правила уже перенесены.
func (r *Runner) Run(ctx context.Context) (Report, error) {
	// Отмена запроса не должна обрывать перенос на середине: finish всё
	// равно уберёт файлы правил в .bak. Свои таймауты на запрос у клиента
	// firc есть.
	ctx = context.WithoutCancel(ctx)
	r.mu.Lock()
	defer r.mu.Unlock()
	if err := r.checkPending(); err != nil {
		return Report{}, err
	}
	rules, err := r.loadRules()
	if err != nil {
		return Report{}, err
	}
	live, err := r.firc.Interfaces(ctx)
	if err != nil {
		return Report{}, fmt.Errorf("выходы firc: %w", err)
	}
	groups, err := r.firc.Groups(ctx)
	if err != nil {
		return Report{}, fmt.Errorf("группы firc: %w", err)
	}
	taken := groupNames(groups)
	known := make(map[string]bool, len(groups))
	for _, g := range groups {
		known[g.ID] = true
	}
	rep := Report{Outcome: "moved"}
	for _, ru := range rules {
		rep.Rules = append(rep.Rules, r.move(ctx, ru, live, taken, known))
	}
	return r.finish(rep)
}

// Decline фиксирует отказ: объекты NDMS не трогаются, ctx не нужен (только
// файлы).
func (r *Runner) Decline(ctx context.Context) (Report, error) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if err := r.checkPending(); err != nil {
		return Report{}, err
	}
	rules, err := r.loadRules()
	if err != nil {
		return Report{}, err
	}
	rep := Report{Outcome: "declined"}
	for _, ru := range rules {
		reason := "перенос отклонён: правило осталось в NDMS"
		if !hasTarget(ru.plan) {
			reason = noTargetReason(ru.plan.Kind)
		}
		rep.Rules = append(rep.Rules, RuleResult{
			Kind: ru.plan.Kind, Name: ru.plan.Name, Interfaces: []string{}, Reason: reason,
		})
	}
	return r.finish(rep)
}

// finish: отчёт → флаг → переименование файлов правил в .bak (прежний .bak
// перезаписывается). Шаги не прерывают друг друга: после переноса повторный
// запуск недопустим, поэтому флаг ставится и при несохранённом отчёте. Отказ
// переименования не ошибка — флаг уже стоит. Копия нужна правилам, которых в
// NDMS нет (списки «Без туннеля» 2.22): их подсети есть только в файле.
func (r *Runner) finish(rep Report) (Report, error) {
	rep.At = time.Now().UTC().Format(time.RFC3339)
	var errs []error
	if err := writeReport(r.dataDir, rep); err != nil {
		errs = append(errs, fmt.Errorf("отчёт не сохранён: %w", err))
	}
	if err := r.settings.Update(func(s *storage.Settings) error {
		s.RoutesMigrationOffered = true
		return nil
	}); err != nil {
		errs = append(errs, fmt.Errorf("отметка переноса не сохранена: %w", err))
	}
	// Принятый риск: если не сохранились и флаг, и переименование файлов,
	// Pending останется true, и повторный запуск создаст группы второй раз
	// (нужны два одновременных отказа записи).
	for _, f := range legacyFiles {
		p := filepath.Join(r.dataDir, f)
		_ = os.Rename(p, p+".bak")
	}
	return rep, errors.Join(errs...)
}

// assess — что известно о правиле без изменений: потери, имена ядра выходов
// и имя будущей группы. Нет ни одного выхода — Reason, имени группы нет.
func (r *Runner) assess(ctx context.Context, ru legacyRule, live []fircpkg.Iface, taken map[string]bool) (RuleResult, []string) {
	p := ru.plan
	if !hasTarget(p) {
		return RuleResult{
			Kind: p.Kind, Name: p.Name, Interfaces: []string{},
			Losses: p.Losses, Reason: noTargetReason(p.Kind),
		}, nil
	}
	names, losses := KernelNames(ctx, p.Targets, live, r.names)
	res := RuleResult{
		Kind: p.Kind, Name: p.Name, Stricter: p.Stricter,
		Interfaces: append([]string{}, names...),
		Losses:     append(append([]string(nil), p.Losses...), losses...),
	}
	if len(names) == 0 {
		res.Reason = "ни одна цель не найдена: правило осталось в NDMS"
		return res, nil
	}
	res.GroupName = freeName(p.Name, taken)
	return res, names
}

// hasTarget — у правила задана хоть одна цель. Без цели (список «Без
// туннеля» 2.22) правило в NDMS ничего не направляло.
func hasTarget(p Plan) bool {
	return slices.ContainsFunc(p.Targets, func(t Target) bool { return t.TunnelID != "" || t.NDMSName != "" })
}

func noTargetReason(kind string) string {
	f := legacyFiles[0]
	if kind == "static" {
		f = legacyFiles[1]
	}
	return "цель не задана: правило не действовало в NDMS; исходный список сохранён в " + f + ".bak"
}

// RemoveFiles — все файлы переноса в dataDir (удаление пакета): файлы
// правил, их .bak и отчёт.
func RemoveFiles(dataDir string) {
	for _, f := range legacyFiles {
		os.Remove(filepath.Join(dataDir, f))
		os.Remove(filepath.Join(dataDir, f+".bak"))
	}
	os.Remove(filepath.Join(dataDir, reportFile))
}

// move переносит одно правило: группа firc → чтение обратно → снос NDMS.
// Снос отказал, ничего не сняв, — группа удаляется обратно (правило осталось
// в NDMS); снял часть — группа остаётся (иначе часть правила не шла бы никуда).
func (r *Runner) move(ctx context.Context, ru legacyRule, live []fircpkg.Iface, taken, known map[string]bool) RuleResult {
	res, names := r.assess(ctx, ru, live, taken)
	if len(names) == 0 {
		return res
	}
	remove, what, err := r.ndmsRemover(ctx, ru)
	if err != nil {
		res.Reason = err.Error() + ": правило осталось в NDMS"
		return res
	}
	res.Losses = append(res.Losses, r.subscriptionLosses(ctx, ru.plan.Lists)...)
	id, err := r.createGroup(ctx, res.GroupName, ru.plan, names, known)
	// Имя занято после любой попытки: группа могла остаться и при ошибке.
	taken[res.GroupName] = true
	if err != nil {
		res.Reason = "группа firc не создана: " + err.Error()
		return res
	}
	known[id] = true
	removedAny, err := remove(ctx)
	if err != nil && !removedAny {
		res.Reason = r.undo(ctx, id, fmt.Errorf("объекты NDMS не сняты: %w", err)).Error()
		return res
	}
	if err != nil {
		res.Losses = append(res.Losses, fmt.Sprintf(
			"объекты NDMS сняты не полностью (%s): %v; остаток снять вручную", what, err))
	}
	res.Moved = true
	return res
}

// ndmsRemover — снос объектов правила и их описание для отчёта; имя
// интерфейса NDMS статического списка выясняется до создания группы, чтобы
// не откатывать её зря.
func (r *Runner) ndmsRemover(ctx context.Context, ru legacyRule) (func(context.Context) (bool, error), string, error) {
	if ru.plan.Kind == "dns" {
		return func(ctx context.Context) (bool, error) { return r.ndms.RemoveDNSList(ctx, ru.slug) },
			fmt.Sprintf("группы %s_pN и их dns-proxy route", ru.slug), nil
	}
	name, err := r.names.ResolveInterface(ctx, ru.tunnelID)
	if err != nil || name == "" {
		return nil, "", fmt.Errorf("интерфейс NDMS туннеля %s не найден", ru.tunnelID)
	}
	subnets := make([]string, 0, len(ru.plan.Rules))
	for _, rule := range ru.plan.Rules {
		subnets = append(subnets, rule.Rule)
	}
	return func(ctx context.Context) (bool, error) { return r.ndms.RemoveStaticList(ctx, name, subnets) },
		"маршруты подсетей на " + name, nil
}

// createGroup создаёт группу (большую — порциями) и читает её обратно. При
// ошибке группы в firc быть не должно: созданное удаляется, а неудачная
// уборка дописывается в ошибку. known — id групп, существовавших до этого
// правила.
func (r *Runner) createGroup(ctx context.Context, name string, p Plan, names []string, known map[string]bool) (string, error) {
	lists := make([]fircpkg.NewList, 0, len(p.Lists))
	for _, u := range p.Lists {
		lists = append(lists, fircpkg.NewList{URL: u, Interval: listInterval})
	}
	first, rest := SplitRules(fircpkg.NewGroup{
		Name: name, Enable: p.Enable, Interface: names, Rules: p.Rules, Lists: lists,
	}, maxCreateBody)
	if first.Rules == nil {
		first.Rules = []fircpkg.NewRule{} // nil ушёл бы демону как null
	}
	id, err := r.firc.CreateGroup(ctx, first)
	if err != nil {
		return "", r.dropOrphans(ctx, name, known, err)
	}
	fail := func(cause error) (string, error) { return "", r.undo(ctx, id, cause) }
	for _, rule := range rest {
		if err := r.firc.AddGroupRuleNoSave(ctx, id, rule); err != nil {
			return fail(fmt.Errorf("правило %s не добавлено: %w", rule.Rule, err))
		}
	}
	if len(rest) > 0 {
		if err := r.firc.SaveConfig(ctx); err != nil {
			return fail(fmt.Errorf("конфигурация firc не сохранена: %w", err))
		}
	}
	groups, err := r.firc.Groups(ctx)
	if err != nil {
		return fail(fmt.Errorf("группа не прочитана обратно: %w", err))
	}
	if !slices.ContainsFunc(groups, func(g fircpkg.GroupBrief) bool { return g.ID == id }) {
		return fail(fmt.Errorf("созданной группы %s нет в firc", id))
	}
	return id, nil
}

// dropOrphans — CreateGroup отказал на стороне клиента (таймаут), а демон
// мог группу создать и сохранить: такую (имя name, id не из known) удаляем.
func (r *Runner) dropOrphans(ctx context.Context, name string, known map[string]bool, cause error) error {
	ctx = context.WithoutCancel(ctx)
	groups, err := r.firc.Groups(ctx)
	if err != nil {
		return fmt.Errorf("%w; группа «%s» может остаться в firc: список групп не прочитан: %v", cause, name, err)
	}
	for _, g := range groups {
		if g.Name != name || known[g.ID] {
			continue
		}
		if err := r.firc.DeleteGroup(ctx, g.ID); err != nil {
			return fmt.Errorf("%w; группа «%s» (%s) может остаться в firc: %v", cause, name, g.ID, err)
		}
	}
	return cause
}

// undo удаляет созданную группу и возвращает cause; неудачный откат
// дописывается к причине (двух действующих маршрутов на правило быть не
// должно — человек должен это увидеть).
func (r *Runner) undo(ctx context.Context, id string, cause error) error {
	if err := r.firc.DeleteGroup(context.WithoutCancel(ctx), id); err != nil {
		return fmt.Errorf("%w; откат не удался: группа %s осталась в firc: %v", cause, id, err)
	}
	return cause
}

func groupNames(groups []fircpkg.GroupBrief) map[string]bool {
	m := make(map[string]bool, len(groups))
	for _, g := range groups {
		m[g.Name] = true
	}
	return m
}

// freeName — name, а если занято — с суффиксом « (NDMS)» и номером.
func freeName(name string, taken map[string]bool) string {
	if !taken[name] {
		return name
	}
	cand := name + ndmsSuffix
	for i := 2; taken[cand]; i++ {
		cand = fmt.Sprintf("%s (NDMS %d)", name, i)
	}
	return cand
}

// Копия dnsroute.GroupSlug/sanitizeGroupName: слаг имён object-group, под
// которыми прежний рантайм создавал объекты списка. Пакет dnsroute удаляется
// вместе со старым рантаймом, импортировать его нельзя.

func groupSlug(listID, listName string) string {
	slug := sanitizeGroupName(listName)
	if slug != "" {
		return slug
	}
	return strings.TrimPrefix(listID, "list_")
}

const maxGroupNamePart = 20

func sanitizeGroupName(name string) string {
	var b strings.Builder
	b.Grow(len(name))
	for _, r := range strings.ToLower(name) {
		if tr, ok := cyrTranslit[r]; ok {
			b.WriteString(tr)
		} else if (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9') {
			b.WriteRune(r)
		} else {
			b.WriteRune('_')
		}
	}
	s := collapseUnderscores.ReplaceAllString(b.String(), "_")
	s = strings.Trim(s, "_")
	if utf8.RuneCountInString(s) > maxGroupNamePart {
		runes := []rune(s)
		s = string(runes[:maxGroupNamePart])
		s = strings.TrimRight(s, "_")
	}
	return s
}

var collapseUnderscores = regexp.MustCompile(`_+`)

var cyrTranslit = map[rune]string{
	'а': "a", 'б': "b", 'в': "v", 'г': "g", 'д': "d", 'е': "e", 'ё': "yo",
	'ж': "zh", 'з': "z", 'и': "i", 'й': "y", 'к': "k", 'л': "l", 'м': "m",
	'н': "n", 'о': "o", 'п': "p", 'р': "r", 'с': "s", 'т': "t", 'у': "u",
	'ф': "f", 'х': "kh", 'ц': "ts", 'ч': "ch", 'ш': "sh", 'щ': "sch",
	'ъ': "", 'ы': "y", 'ь': "", 'э': "e", 'ю': "yu", 'я': "ya",
}
