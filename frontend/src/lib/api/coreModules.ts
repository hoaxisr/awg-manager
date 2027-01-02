// Компоненты (модули ядра 3.0): список, каталог, установка — MODULES.md §4.
import { coreFetch } from './core';

export interface L10n {
	ru: string;
	en: string;
}

export type ModuleState = 'stopped' | 'starting' | 'running' | 'waiting' | 'failed' | 'outdated';

/** Пункт меню из манифеста; `section` объектом — новый раздел. */
export interface MenuItem {
	section: string | { id: string; label: L10n; icon: string };
	id: string;
	href: string;
	label: L10n;
	order: number;
}

export interface ModuleRow {
	name: string;
	/** Нет, если файлы не прочитаны. */
	version?: string;
	/** `flag` — запущен разработчиком: не ставится и не снимается. */
	source: 'catalog' | 'thirdParty' | 'flag';
	title: L10n;
	description: L10n;
	state: ModuleState;
	reason?: OpError;
	waitingFor?: { kind: string; id: string };
	/** У движка: группа и компонент, который в ней сейчас включён. */
	exclusive?: { group: string; holder?: string };
	stderrTail?: string[];
	/** Убрать за собой не сможет: хук удаления запустить нечем, и ядро его пропустит. */
	hookless?: boolean;
	/** На время сохранения резервной копии ядро его останавливает. */
	backupStops?: boolean;
	/** Пусто, пока над ним идёт операция. */
	actions: string[];
	/** «Обновить все» поставит версию новее; какую — в каталоге. */
	update?: boolean;
	menu: MenuItem[];
	/** Адреса страниц; манифест не прочитан — пусто. */
	ui: { routes: string[] };
	/** Файл страницы: у модуля, который принёс её сам; в адресе — версия. */
	entry?: string;
	/** Карточка на «Обзоре»: объявил модуль в манифесте. `href` нет — вести некуда. */
	card?: { title: L10n; href?: string };
}

export interface CatalogEntry {
	name: string;
	title: L10n;
	description: L10n;
	requires: string[];
	/** Группа движков: в ней установлен один компонент. */
	exclusive?: string;
	group: string;
	/** Адреса страниц. */
	routes: string[];
	/** Версия в списке; `needsCore` или `noVersion` — поставить её нельзя. */
	version: string;
	/** Что нового в `version`. */
	notes?: L10n;
	/** Какой AWG Manager нужен этой версии; нынешний годен — поля нет. */
	needsCore?: string;
	/** Для этого AWG Manager версии нет. */
	noVersion?: true;
	/** Не установлен или версия не прочитана — поля нет. */
	installedVersion?: string;
	/** «Обновить все» поставит `version` вместо `installedVersion`. */
	update: boolean;
	/** Сколько скачает установка или обновление сейчас: тот же движок второй раз не качается. */
	size: number;
	unpackedSize: number;
	/** Сколько займёт на этом накопителе. */
	diskBytes: number;
	installed: boolean;
}

export interface OpError {
	code: string;
	message: string;
	details?: Record<string, unknown>;
}

/** Отказ операции над компонентом; `kind` — что не вышло. */
export type ModuleError = OpError &
	(
		| { kind: 'install' }
		/** `force` — «Удалить всё равно» обойдёт этот отказ; `settings` — что просили, повтор шлёт то же. */
		| { kind: 'uninstall'; force: boolean; settings: KeepSettings }
	);

/** Отказ загрузки по ссылке или установки нового стороннего; имя и название — если их успели прочитать. */
export interface ThirdError extends OpError {
	kind: 'probe' | 'install';
	name?: string;
	title?: L10n;
}

export interface Step {
	name: string;
	kind: 'install' | 'uninstall';
	state: 'pending' | 'running' | 'done' | 'failed' | 'skipped';
}

export interface Operation {
	id: number;
	/** `null` — загрузка стороннего, имя ещё не известно. */
	name: string | null;
	/** Только у ставимого стороннего: ни в каталоге, ни в списке его ещё нет. */
	title?: L10n;
	/** `backup` и `restore` — резервная копия держит тот же слот, `core` — обновление самой панели. */
	kind: 'install' | 'uninstall' | 'probe' | 'backup' | 'restore' | 'core';
	/** Только у набора, пока его не прервали. */
	cancellable: boolean;
	/** Только у набора; у остальных операций пусто. */
	steps: Step[];
}

export interface Pending {
	name: string;
	author: string | null;
	version: string;
	title: L10n;
	/** Ссылка без строки запроса; отсутствует при установке из локального файла. */
	source?: string;
	sha256: string;
	capabilities: string[];
	public: string[];
	/** Ключи, читаемые у других компонентов и открываемые им. */
	reads: string[];
	shares: string[];
	/** Движок: установлен может быть только один из группы; `locks` — службы вне AWG Manager, которым он мешает. */
	exclusive?: { group: string; locks: { title: string }[] };
	requires: { modules: string[]; kmod: boolean };
	missing: string[];
	size: number;
	unpackedSize: number;
	/** Сколько занимает на этом накопителе, пока ждёт. */
	diskBytes: number;
	installed?: string;
	installedSource?: string;
	same: boolean;
}

/** Сторонний из нашего списка: только с архивом под это ядро; ставится по `url`, как по ссылке. */
export interface CatalogExternal {
	name: string;
	title: L10n;
	description: L10n;
	group: string;
	author: string;
	url: string;
	installed: boolean;
}

export interface CatalogView {
	modules: CatalogEntry[];
	external: CatalogExternal[];
	/** Когда получен список, Unix-секунды; `null` — ещё ни разу. */
	receivedAt: number | null;
	/** Почему не удался последний запрос списка; прежний список при этом остаётся. */
	catalogError: OpError | null;
	operation: Operation | null;
	errors: Record<string, ModuleError>;
	pending: Pending | null;
	probeError: ThirdError | null;
	/** `null` — неизвестно. */
	freeBytes: number | null;
	/** Запас, который установка обязана оставить. */
	reserveBytes: number;
	/**
	 * `replacedBytes` — сколько освободит замена версии: её манифест лежит, пока ставится новая.
	 * `relink` — у стороннего нет ссылки для «Обновить»: новую версию ставят файлом или по ссылке.
	 */
	installed: Record<string, { diskBytes: number; replacedBytes: number; relink?: true }>;
}

/** Поток `modules:progress`; у шага без меры `done` и `total` — 0. */
export interface Progress {
	name: string | null;
	step: 'download' | 'verify' | 'unpack' | 'start';
	done: number;
	total: number;
}

export type KeepSettings = 'keep' | 'delete';

const BASE = '/api/modules';

function send<T = void>(path: string, body?: unknown, method = 'POST'): Promise<T> {
	return coreFetch<T>(BASE + path, { method, body });
}

const one = (name: string) => `/${encodeURIComponent(name)}`;

export const listModules = () => coreFetch<ModuleRow[]>(BASE);

export const getCatalog = () => coreFetch<CatalogView>(`${BASE}/catalog`);

/** Набор одной операцией; `id` — её номер. */
export const applySet = (install: string[], uninstall: { name: string; settings: KeepSettings }[]) =>
	send<{ id: number }>('/apply', { install, uninstall });

/** «Обновить все»: компоненты каталога, у которых `update`. */
export const updateAll = () => send('/update');

export const abortOperation = (id: number) => send(`/operation/${id}`, undefined, 'DELETE');

export const installModule = (name: string) => send(`${one(name)}/install`);

/** `force` — «Удалить всё равно». */
export const uninstallModule = (name: string, settings: KeepSettings, force?: boolean) =>
	send(`${one(name)}/uninstall`, force ? { settings, force } : { settings });

export const moduleAction = (name: string, action: 'start' | 'stop' | 'reset') => send(`${one(name)}/${action}`);

/** Предел размера архива стороннего компонента (`THIRD_ARCHIVE_MAX` в ядре): 64 МиБ. */
export const THIRD_ARCHIVE_MAX_BYTES = 64 * 1024 * 1024;

export const probeThirdParty = (url: string) => send('/probe', { url });

/** Загрузить локальный архив `.tar.zst` сырым `application/octet-stream` без имени файла и URL. */
export const probeThirdPartyFile = (file: Blob, signal?: AbortSignal) =>
	coreFetch<void>(`${BASE}/probe-file`, { method: 'POST', body: file, signal });

/** `replaces` — движок, вместо которого он встанет. */
export const confirmThirdParty = (sha256: string, replaces?: string) => send('/confirm', { sha256, replaces });

export const cancelPending = () => send('/pending', undefined, 'DELETE');

/** Только отказ: скачанное и загрузку могли начать с другого устройства. */
export const hideThirdError = () => send('/probe-error', undefined, 'DELETE');
