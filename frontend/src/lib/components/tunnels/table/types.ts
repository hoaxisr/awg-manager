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
	/** Нет — колонка переключателя пустая. */
	toggle?: TunnelRowToggle;
	/** «AmneziaWG 2.0», «ядро». */
	type: string;
	typeSub?: string;
	/** Красный значок «not default»: интерфейс может не работать в политиках доступа. */
	notDefaultRoute?: boolean;
	/** Автопилот WARP: значок у имени, ведёт в диагностику. */
	warpAutopilot?: WarpAutopilotInfo;
	server?: { host: string; port?: string; hidden: boolean; ontoggle: () => void };
	state: { label: string; tone: RowTone; title?: string };
	/** «↓ 12 Мбит/с ↑ 1 Мбит/с». */
	traffic?: string;
	/** Активный узел; на телефоне не показывается. */
	node?: string;
	/** Значения текстовых колонок по key; объект — с цветом и подсказкой. На телефоне не показываются. */
	cells?: Record<string, string | TunnelCell>;
	/** Есть — у имени стрелка; open — под строкой рисуется expansion. */
	expand?: { open: boolean; ontoggle: () => void };
}

interface TunnelColumnBase {
	label: string;
	sortKey?: string;
}

export type TunnelColumn =
	| (TunnelColumnBase & { id: 'type' | 'server' | 'node' | 'state' | 'traffic' })
	/** 'text': key — ключ в row.cells, уникален среди колонок. */
	| (TunnelColumnBase & { id: 'text'; key: string });
