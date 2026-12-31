import type { Copy } from 'lucide-svelte';
import type { WarpAutopilotInfo } from '$lib/types';
import type { SingboxDelayState } from '$lib/utils/singboxDelay';

export type RowTone = 'success' | 'warning' | 'danger' | 'muted';

export interface PingView {
	/** «45 мс» или прочерк. */
	label: string;
	state: SingboxDelayState;
	title: string;
}

export interface TunnelRowToggle {
	checked: boolean;
	/** Положение неизвестно: ручка посередине. */
	mixed?: boolean;
	disabled?: boolean;
	busy?: boolean;
	title?: string;
	onchange: () => void;
}

export interface TunnelCell {
	text: string;
	tone: RowTone;
	title?: string;
}

export interface TunnelRowView {
	key: string;
	name: string;
	/** Строка под именем: адрес, режим. */
	sub?: string;
	/** Имя — ссылка на страницу. */
	href?: string;
	/** Имя — кнопка: открывает окно, а не страницу. */
	onopen?: () => void;
	/** Значок замка у имени. */
	locked?: boolean;
	/** Точка у имени: есть активность или нет; со скрытым текстом для чтения с экрана. */
	activity?: 'online' | 'offline';
	/** Кнопка копирования этого значения рядом с именем. */
	copy?: string;
	/** Кнопка-значок перед «⋮». `disabled` — причина словами: кнопка недоступна. */
	quick?: { label: string; icon: typeof Copy; disabled?: string; onclick: () => void };
	/** Нет — колонка переключателя пустая. */
	toggle?: TunnelRowToggle;
	/** «AmneziaWG 2.0», «ядро». Нет — ячейка пустая. */
	type?: string;
	typeSub?: string;
	/** typeSub на телефоне не показывать: рядом с трафиком от него остаются две буквы. */
	typeSubWide?: boolean;
	/** Значок «Не для политик доступа»: у туннеля нет маршрута по умолчанию. */
	notDefaultRoute?: boolean;
	/** Автопилот WARP: значок у имени, ведёт в диагностику. */
	warpAutopilot?: WarpAutopilotInfo;
	server?: { host: string; port?: string; hidden: boolean; ontoggle: () => void };
	/** Нет — ячейка пустая. */
	state?: {
		label: string;
		tone: RowTone;
		title?: string;
		/** Приглушённо после подписи: сколько работает или почему нет. */
		sub?: string;
		/** Ссылка под подписью: что с этим делать. */
		action?: { label: string; href: string };
		/** Плашка состояния вместо цветного текста. */
		badge?: 'ok' | 'off' | 'warn' | 'err';
		/** Точка тона перед подписью обычного цвета. */
		dot?: boolean;
		/** На телефоне не показывать (прочерк). */
		wide?: boolean;
	};
	/** Задержка через туннель; нажатие измеряет заново. Нет — ячейка пустая. */
	ping?: PingView & { checking: boolean; onclick: () => void };
	/** «↓ 12 Мбит/с ↑ 1 Мбит/с». */
	traffic?: string;
	/** traffic на телефоне не показывать (прочерк). */
	trafficWide?: boolean;
	/** Активный узел; на телефоне не показывается. */
	node?: string;
	/** Значения текстовых колонок по key; объект — с цветом и подсказкой. На телефоне не показываются. */
	cells?: Record<string, string | TunnelCell>;
	/** Есть — у имени стрелка; open — под строкой рисуется expansion. */
	expand?: { open: boolean; ontoggle: () => void };
}

/** Строка, у которой type и state заданы всегда (туннели, подписки, WARP): читать их можно без проверки. */
export type TunnelRowViewFull = TunnelRowView & Required<Pick<TunnelRowView, 'type' | 'state'>>;

interface TunnelColumnBase {
	label: string;
	sortKey?: string;
}

/** Колонка видна на телефоне отдельной строкой (одна строка, многоточие). У type/state/traffic своя область сетки. */
interface PhoneOptIn {
	phone?: boolean;
}

export type TunnelColumn =
	| (TunnelColumnBase & { id: 'type' | 'state' | 'ping' | 'traffic' })
	| (TunnelColumnBase & PhoneOptIn & { id: 'server' | 'node' })
	/** 'text': key — ключ в row.cells, уникален среди колонок. */
	| (TunnelColumnBase & PhoneOptIn & { id: 'text'; key: string });
