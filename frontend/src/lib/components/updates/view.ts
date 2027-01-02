// Что показывает страница «Обновления и компоненты»: чистые функции от ответов ядра.
import { THIRD_ARCHIVE_MAX_BYTES, type CatalogEntry, type CatalogView, type KeepSettings, type L10n, type ModuleRow, type OpError, type Progress, type Step, type ThirdError } from '$lib/api/coreModules';
import { locale as currentLocale, m } from '$lib/i18n';
import { formatBytes } from '$lib/utils/format';
import { reasonView } from './componentReason';
import { swapFailure, type FailedSwap } from './swapFailure';
import { blockOf, blockText, versionOf, type VersionView } from './versions';

type Lang = keyof L10n;

export interface TableRow {
	name: string;
	title: string;
	description: string;
	href: string | null;
	thirdParty: boolean;
	version: VersionView;
	tone: 'ok' | 'err' | 'warn' | 'off' | 'busy';
	status: string;
	more: 'reason' | 'details' | null;
	diskBytes: number | null;
}

export type Status = Pick<TableRow, 'tone' | 'status' | 'more'>;

const entryOf = (cat: CatalogView, name: string) => cat.modules.find((e) => e.name === name);

export function titleOf(name: string, list: ModuleRow[], cat: CatalogView, locale: Lang): string {
	const op = cat.operation;
	const known = list.find((r) => r.name === name) ?? entryOf(cat, name) ?? (op?.name === name ? op : undefined);
	return known?.title?.[locale] ?? name;
}

/** Шаги, которые идут или ещё начнутся. */
export function activeSteps({ operation: op }: CatalogView): Step[] {
	if (!op) return [];
	// Шаги есть только у набора: одиночная операция — сама себе шаг. Загрузка стороннего его не меняет.
	if (op.steps.length === 0) {
		return op.name !== null && (op.kind === 'install' || op.kind === 'uninstall') ? [{ name: op.name, kind: op.kind, state: 'running' }] : [];
	}
	// Прерванный набор доделывает идущий шаг, а неначатые не начинает.
	return op.steps.filter((s) => s.state === 'running' || (s.state === 'pending' && op.cancellable));
}

const MIB = 1024 * 1024;

/** Число мегабайт без единицы — для «6,2 из 9,8 МБ». */
export const mib = (bytes: number) => (bytes / MIB).toLocaleString(currentLocale.current, { maximumFractionDigits: 1 });

export function progressText(p: Progress): string {
	switch (p.step) {
		case 'download': {
			// Размер стороннего знает только сервер, и говорит его не каждый.
			if (p.total === 0) return m.components_progress_downloaded({ done: mib(p.done) });
			return m.components_progress_download({ done: mib(p.done), total: mib(p.total) });
		}
		case 'verify':
			return m.components_progress_verify();
		case 'unpack':
			return m.components_progress_unpack();
		case 'start':
			return m.components_state_starting();
	}
}

export function stepStatus(step: Step, progress: Progress | null): Status {
	if (step.state === 'pending') return { tone: 'off', status: m.components_state_queued(), more: null };
	if (step.kind === 'uninstall') return { tone: 'busy', status: m.components_state_removing(), more: null };
	const status = progress?.name === step.name ? progressText(progress) : m.components_state_installing();
	return { tone: 'busy', status, more: null };
}

/** Файлы негодны, а не остановился сам. */
export const isBroken = (row: ModuleRow) => row.state === 'failed' && Boolean(row.hookless);

/** Чего ждёт компонент; `tunnel` — имя туннеля, если его знают. */
function waitingText(dep: ModuleRow['waitingFor'], title: (name: string) => string, tunnel?: string): string {
	const { kind, id } = dep ?? { kind: '', id: '' };
	if (kind === 'module') return title(id);
	if (kind === 'tunnel') return m.components_wait_tunnel({ name: tunnel ?? id });
	return kind === 'iface' ? m.components_wait_iface({ name: id }) : id;
}

export function stateStatus(row: ModuleRow, title: (name: string) => string, tunnel?: string): Status {
	switch (row.state) {
		case 'running':
			// Своё обновляется в строке таблицы и снимается в наборе, а стороннее обновить больше негде.
			return { tone: 'ok', status: m.components_state_running(), more: row.source === 'thirdParty' ? 'details' : null };
		case 'starting':
			return { tone: 'off', status: m.components_state_starting(), more: 'details' };
		case 'waiting':
			return { tone: 'warn', status: m.components_state_waiting({ what: waitingText(row.waitingFor, title, tunnel) }), more: 'details' };
		case 'stopped':
			return { tone: 'off', status: m.components_state_stopped(), more: 'details' };
		case 'failed':
			return { tone: 'err', status: isBroken(row) ? m.components_state_broken() : m.components_state_failed(), more: 'reason' };
		case 'outdated': {
			// Причины нет только у того, что обновится из списка.
			const status = row.actions.includes('install') || !row.reason ? m.components_state_outdated() : reasonView(row.reason).text;
			return { tone: 'warn', status, more: 'details' };
		}
	}
}

/** `locale` — язык названий и описаний из ядра. */
export function tableRows(list: ModuleRow[], cat: CatalogView, progress: Progress | null, locale: Lang): TableRow[] {
	const steps = activeSteps(cat);
	const title = (name: string) => titleOf(name, list, cat, locale);
	const rows = list.map((row): TableRow => {
		const step = steps.find((s) => s.name === row.name);
		const thirdParty = row.source === 'thirdParty';
		const version = versionOf(row, entryOf(cat, row.name), locale);
		const shown = stateStatus(row, title);
		// Причину рядом уже говорит столбец версии или плашка о списке.
		const told = row.state === 'outdated' && (version.block || row.reason?.code === 'catalog_unread');
		return {
			name: row.name,
			title: row.title[locale],
			description: row.description[locale],
			// Страницы стороннего в панели пока нет.
			href: thirdParty ? null : (row.menu[0]?.href ?? null),
			thirdParty,
			version,
			...(step ? stepStatus(step, progress) : told ? { ...shown, status: m.components_state_outdated() } : shown),
			diskBytes: cat.installed[row.name]?.diskBytes ?? null,
		};
	});
	const coming = steps.filter((s) => s.kind === 'install' && !list.some((r) => r.name === s.name));
	return rows.concat(
		coming.map((step) => ({
			name: step.name,
			title: title(step.name),
			description: entryOf(cat, step.name)?.description[locale] ?? '',
			href: null,
			thirdParty: entryOf(cat, step.name) === undefined,
			version: { now: entryOf(cat, step.name)?.version ?? null, next: null, update: false, size: 0, notes: [], block: null },
			...stepStatus(step, progress),
			diskBytes: null,
		})),
	);
}

export interface Failure {
	name: string;
	title: string;
	text: string;
	hint: string;
	/** Причина словами ядра — под раскрытием. */
	technical: string;
	/** Не вышло удаление — что просили сделать с настройками: `retry` и `force` шлют то же. `null` — не вышла установка. */
	settings: KeepSettings | null;
	/** Не вышла замена движка: `retry` повторяет её целиком, а не одно удаление или установку. */
	swap: FailedSwap | null;
	actions: ('retry' | 'force')[];
	/** Чем грозит «Удалить всё равно». */
	forceWarning: string;
}

/** Коды, к которым совета нет; что именно случилось, говорит ядро под раскрытием. */
const CAUSES: Record<string, () => string> = {
	not_found: m.components_fail_not_found,
	unavailable: m.components_fail_unavailable,
	version_mismatch: m.components_fail_version,
	internal: m.components_fail_internal,
	ndms_rejected: m.components_fail_ndms_rejected,
	ndms_timeout: m.components_fail_ndms_timeout,
};

/** О чём отказ: о наборе целиком, о стороннем — у него свой автор и повтора рядом нет — о локальном файле или об одном своём. */
type About = 'set' | 'third' | 'own' | 'file';

export function explain(e: OpError, title: (name: string) => string, about: About): Pick<Failure, 'text' | 'hint'> {
	const d = e.details ?? {};
	// Код при этом — от нужного компонента: у него своя плашка с советом.
	if (typeof d.dependency === 'string') return { text: m.components_fail_dependency({ name: title(d.dependency) }), hint: '' };
	if (Array.isArray(d.dependents)) {
		const names = d.dependents.map((n) => title(String(n))).join(', ');
		return { text: about === 'set' ? m.components_fail_set_dependents({ names }) : m.components_fail_dependents({ names }), hint: '' };
	}
	if (typeof d.core === 'string') return { text: m.components_fail_needs_core({ version: d.core }), hint: '' };
	switch (e.code) {
		// Остальное под этим кодом — «не сейчас», а здесь повтор не поможет.
		case 'conflict':
			if (d.relink === true) return { text: m.components_fail_relink(), hint: m.components_fail_relink_hint() };
			// У стороннего это отказ начатой замены: скачанное уже стёрто.
			if (typeof d.occupied === 'string' && about === 'third') return { text: m.components_fail_stuck({ name: title(d.occupied) }), hint: m.components_fail_swap_third() };
			if (typeof d.occupied === 'string') return { text: m.components_fail_occupied({ name: title(d.occupied) }), hint: about === 'own' ? m.components_fail_occupied_hint() : '' };
			if (typeof d.name === 'string') return { text: m.components_fail_set_changed({ name: title(d.name) }), hint: '' };
			return { text: m.components_fail_conflict(), hint: '' };
		case 'no_space': {
			const advice = m.components_fail_no_space_hint();
			const numbers =
				typeof d.need === 'number' && typeof d.have === 'number'
					? `${m.components_fail_no_space_numbers({ need: formatBytes(d.need), have: formatBytes(d.have) })} `
					: '';
			return { text: m.components_fail_no_space(), hint: numbers + advice };
		}
		case 'download_failed':
			// `via` ядро кладёт, только когда не пустил сам туннель загрузок.
			if (typeof d.via === 'string') return { text: m.components_fail_download(), hint: m.components_fail_download_via() };
			return { text: m.components_fail_download(), hint: about === 'third' ? m.components_fail_download_hint_third() : m.components_fail_download_hint() };
		case 'hash_mismatch':
			return { text: m.components_fail_archive(), hint: m.components_fail_archive_hint() };
		// Повреждён, под другую архитектуру, нарушает правила — код один; что именно, говорит ядро под раскрытием.
		case 'bad_archive':
			return { text: m.components_fail_bad_archive(), hint: about === 'third' ? m.components_fail_archive_hint_third() : m.components_fail_archive_hint() };
		case 'invalid_body':
			return { text: about === 'file' ? m.components_fail_file() : m.components_fail_link(), hint: '' };
		case 'body_too_large':
			return { text: m.components_third_file_too_large({ max: formatBytes(THIRD_ARCHIVE_MAX_BYTES, 0) }), hint: '' };
		case 'hook_failed':
			return { text: m.components_fail_hook(), hint: '' };
		default:
			return { text: CAUSES[e.code]?.() ?? e.message, hint: '' };
	}
}

function failureTitle(name: string, removal: boolean, absent: boolean): string {
	if (removal) return m.components_fail_uninstall({ name });
	return absent ? m.components_fail_install({ name }) : m.components_fail_update({ name });
}

export function failures(list: ModuleRow[], cat: CatalogView, locale: Lang): Failure[] {
	const title = (name: string) => titleOf(name, list, cat, locale);
	return Object.entries(cat.errors).map(([name, e]) => {
		const row = list.find((r) => r.name === name);
		const actions: Failure['actions'] = [];
		const force = e.kind === 'uninstall' && e.force;
		// `force` обходит два отказа: компонент не убрал за собой либо ядро не убрало его интерфейсы и скрипты.
		const traces = force && e.code !== 'hook_failed';
		const half = swapFailure(name, list, cat, title);
		// Ставится повторно только то, что есть в списке: сторонний взял бы прежнюю ссылку. Отсутствующее не удалить.
		if (e.kind === 'install' ? entryOf(cat, name) !== undefined : row && (!half || half.swap)) actions.push('retry');
		if (force) actions.push('force');
		const { text, hint } = explain(e, title, row?.source === 'thirdParty' ? 'third' : 'own');
		const advice = traces ? m.components_fail_traces() : half?.text ? '' : hint;
		return {
			name,
			title: failureTitle(title(name), e.kind === 'uninstall', !row),
			text: half?.text ?? text,
			hint: [advice, half?.hint].filter(Boolean).join(' '),
			technical: e.message,
			settings: e.kind === 'uninstall' ? e.settings : null,
			swap: half?.swap ?? null,
			actions,
			forceWarning: traces ? m.components_force_traces() : m.components_force_message(),
		};
	});
}

export function thirdFailureTitle(e: ThirdError, locale: Lang): string {
	const name = e.title?.[locale] ?? e.name;
	if (e.kind === 'install') return m.components_fail_install({ name: name ?? '' });
	return name === undefined ? m.components_third_probe_failed() : m.components_third_probe_failed_of({ name });
}

/** Отказ загрузки или установки нового стороннего — плашкой: повторить его можно только по ссылке. */
export function thirdFailure(cat: CatalogView, title: (name: string) => string, locale: Lang) {
	const e = cat.probeError;
	return e && { title: thirdFailureTitle(e, locale), ...explain(e, title, 'third'), technical: e.message };
}

const RIGHTS: Record<string, () => string> = {
	'tunnels.read': m.components_right_tunnels_read,
	'tunnels.write': m.components_right_tunnels_write,
	'ndms.read': m.components_right_ndms_read,
	'ndms.write': m.components_right_ndms_write,
	ports: m.components_right_ports,
	publications: m.components_right_publications,
};

/** Право словами; незнакомое (панель старше ядра) — как есть: скрыть его нельзя. */
export const rightText = (right: string): string => RIGHTS[right]?.() ?? right;

/** Отказ ядра для `SaveError`: `title` называет компоненты вместо имён, совет — отдельно (`note`). */
export function refusal(e: unknown, title: (name: string) => string, about: About = 'own'): { error: unknown; note?: string } {
	const { code, message, details } = (e ?? {}) as Partial<OpError>;
	// Отказа нет либо он не от ядра: обрыв, ошибка браузера.
	if (typeof code !== 'string' || typeof message !== 'string') return { error: e };
	const { text, hint } = explain({ code, message, details }, title, about);
	const cause = new Error(message);
	return { error: text === message ? cause : new Error(text, { cause }), note: hint || undefined };
}

/** Подпись действия; незнакомое (панель старше ядра) — `null`. `update` — установка поставит версию новее. */
export function actionLabel(action: string, row: ModuleRow, update = false): string | null {
	switch (action) {
		case 'start':
			return m.common_start();
		case 'stop':
			return m.common_stop();
		case 'reset':
			return m.components_action_reset();
		case 'uninstall':
			return m.common_delete();
		case 'install':
			return update || row.state === 'outdated' || row.source === 'thirdParty' ? m.common_update() : m.components_action_reinstall();
		default:
			return null;
	}
}

export interface PickItem {
	name: string;
	title: string;
	description: string;
	/** `null` — неизвестно. */
	diskBytes: number | null;
	installed: boolean;
	checked: boolean;
	mark: 'installed' | 'absent' | 'willInstall' | 'willRemove';
	/** Поставить нельзя: версия его или нужного ему — не для этого AWG Manager. */
	blocked: string | null;
}

const LAST_GROUP = 'system';

/** Разделы меню в его порядке; `system` у ядра — «Управление» меню. */
const GROUPS: { id: string; label: () => string }[] = [
	{ id: 'status', label: m.nav_section_status },
	{ id: 'internet', label: m.nav_section_internet },
	{ id: 'servers', label: m.nav_section_servers },
	{ id: 'home', label: m.nav_section_home },
	{ id: 'rules', label: m.nav_section_rules },
	{ id: LAST_GROUP, label: m.nav_section_system },
];

export function initialChecked(list: ModuleRow[]): Set<string> {
	return new Set(list.map((r) => r.name));
}

/**
 * Список установленных сменился при открытом окне. Галочка — отличие от установленного, и по полному набору
 * поставленное не здесь стало бы снимаемым, а снятое — ставимым; остальные галочки — пользователя.
 */
export function carryChecked(prev: ModuleRow[], list: ModuleRow[], checked: Set<string>): Set<string> {
	const next = new Set(checked);
	for (const { name } of list) if (!prev.some((r) => r.name === name)) next.add(name);
	for (const { name } of prev) if (!list.some((r) => r.name === name)) next.delete(name);
	return next;
}

/**
 * Установленный, которого в списке нет, — в последнем разделе: своего ядро не называет, а снять его больше
 * негде, у работающего ссылки в таблице нет.
 */
export function pickGroups(
	list: ModuleRow[],
	cat: CatalogView,
	checked: Set<string>,
	locale: Lang,
): { id: string; label: string; items: PickItem[] }[] {
	const collator = new Intl.Collator(locale);
	const item = (src: { name: string; title: L10n; description: L10n }, diskBytes: number | null): PickItem => {
		const installed = list.some((r) => r.name === src.name);
		const on = checked.has(src.name);
		const block = installed ? undefined : toLay(list, cat, [src.name]).map(blockOf).find(Boolean);
		return {
			name: src.name,
			title: src.title[locale],
			description: src.description[locale],
			diskBytes: cat.installed[src.name]?.diskBytes ?? diskBytes,
			installed,
			checked: on,
			mark: installed ? (on ? 'installed' : 'willRemove') : on ? 'willInstall' : 'absent',
			blocked: block ? blockText(block) : null,
		};
	};
	const sorted = (items: PickItem[]) => items.sort((a, b) => collator.compare(a.title, b.title));
	const entries = cat.modules.filter((e) => list.find((r) => r.name === e.name)?.source !== 'flag');
	const gone = list.filter((r) => r.source === 'catalog' && !entryOf(cat, r.name));
	const groups = GROUPS.map(({ id, label }) => ({
		id,
		label: label(),
		items: sorted([
			...entries.filter((e) => e.group === id).map((e) => item(e, e.diskBytes)),
			...(id === LAST_GROUP ? gone.map((r) => item(r, null)) : []),
		]),
	}));
	groups.push({
		id: 'thirdParty',
		label: m.components_group_third_party(),
		items: sorted(list.filter((r) => r.source === 'thirdParty').map((r) => item(r, null))),
	});
	return groups.filter((g) => g.items.length > 0);
}

/** Отметить — вместе со всем, что ему нужно; снять — вместе со всеми, кому он нужен. */
export function toggle(cat: CatalogView, checked: Set<string>, name: string, on: boolean): Set<string> {
	const chain = new Set([name]);
	// Набор растёт по ходу обхода: добавленное обходится тоже.
	for (const n of chain) {
		const next = on ? (entryOf(cat, n)?.requires ?? []) : cat.modules.filter((e) => e.requires.includes(n)).map((e) => e.name);
		for (const x of next) chain.add(x);
	}
	return on ? new Set([...checked, ...chain]) : new Set([...checked].filter((n) => !chain.has(n)));
}

/** Что ядро поставит ради `names`: они сами и нужное им, кроме уже стоящего и годного (`plan` в ядре). */
function toLay(list: ModuleRow[], cat: CatalogView, names: string[]): CatalogEntry[] {
	const chain = new Set(names);
	// Набор растёт по ходу обхода: добавленное обходится тоже.
	for (const n of chain) for (const r of entryOf(cat, n)?.requires ?? []) chain.add(r);
	return cat.modules.filter((e) => {
		const row = list.find((r) => r.name === e.name);
		return chain.has(e.name) && (!row || row.state === 'outdated' || isBroken(row));
	});
}

export interface PickSummary {
	install: string[];
	uninstall: string[];
	freeBefore: number | null;
	freeAfter: number | null;
	/** Сколько не хватает вместе с самым большим архивом и запасом — как считает ядро (`short`); 0 — хватает. */
	lacking: number;
	/** Не хватает, пока прежние версии на месте: раньше них ядро сотрёт ждущий сторонний (`lay`). */
	tight: boolean;
}

export function pickSummary(list: ModuleRow[], cat: CatalogView, checked: Set<string>): PickSummary {
	const install = cat.modules.filter((e) => checked.has(e.name) && !list.some((r) => r.name === e.name)).map((e) => e.name);
	const uninstall = list.filter((r) => r.source !== 'flag' && !checked.has(r.name)).map((r) => r.name);
	const lay = toLay(list, cat, install);
	const sum = (sizes: number[]) => sizes.reduce((a, b) => a + b, 0);
	const taken = sum(lay.map((e) => e.diskBytes));
	// Уходит и прежняя версия того, что ставится заново.
	const replaced = sum(lay.map((e) => cat.installed[e.name]?.replacedBytes ?? 0));
	const freed = sum(uninstall.map((n) => cat.installed[n]?.diskBytes ?? 0)) + replaced;
	const freeBefore = cat.freeBytes;
	if (freeBefore === null) return { install, uninstall, freeBefore, freeAfter: null, lacking: 0, tight: false };
	const freeAfter = freeBefore - taken + freed;
	// Архив стирается сразу после распаковки: разом лежит один. Ставить нечего — ядро место не сверяет, а наибольшее
	// из ничего — минус бесконечность.
	const spare = Math.max(...lay.map((e) => e.size)) + cat.reserveBytes;
	const lacking = spare - freeAfter;
	return { install, uninstall, freeBefore, freeAfter, lacking: Math.max(0, lacking), tight: lacking + replaced > 0 };
}
