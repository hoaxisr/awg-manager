import type { WarpAutopilotInfo } from '$lib/types';

export type RowTone = 'success' | 'warning' | 'danger' | 'muted';

export interface TunnelRowToggle {
	checked: boolean;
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
	/** Имя — кнопка-ссылка. */
	onopen?: () => void;
	/** Значок замка у имени. */
	locked?: boolean;
	/** Точка у имени: есть активность или нет; со скрытым текстом для чтения с экрана. */
	activity?: 'online' | 'offline';
	/** Кнопка копирования этого значения рядом с именем. */
	copy?: string;
	/** Нет — колонка переключателя пустая. */
	toggle?: TunnelRowToggle;
	/** «AmneziaWG 2.0», «ядро». Нет — ячейка пустая. */
	type?: string;
	typeSub?: string;
	/** Красный значок «not default»: интерфейс может не работать в политиках доступа. */
	notDefaultRoute?: boolean;
	/** Автопилот WARP: значок у имени, ведёт в диагностику. */
	warpAutopilot?: WarpAutopilotInfo;
	server?: { host: string; port?: string; hidden: boolean; ontoggle: () => void };
	/** Нет — ячейка пустая. */
	state?: { label: string; tone: RowTone; title?: string };
	/** «↓ 12 Мбит/с ↑ 1 Мбит/с». */
	traffic?: string;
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
	| (TunnelColumnBase & { id: 'type' | 'state' | 'traffic' })
	| (TunnelColumnBase & PhoneOptIn & { id: 'server' | 'node' })
	/** 'text': key — ключ в row.cells, уникален среди колонок. */
	| (TunnelColumnBase & PhoneOptIn & { id: 'text'; key: string });
