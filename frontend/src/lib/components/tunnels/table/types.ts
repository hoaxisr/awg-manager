export type RowTone = 'success' | 'warning' | 'danger' | 'muted';

export interface TunnelRowToggle {
	checked: boolean;
	disabled?: boolean;
	busy?: boolean;
	title?: string;
	onchange: () => void;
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
	server?: { host: string; port?: string; hidden: boolean; ontoggle: () => void };
	state: { label: string; tone: RowTone; title?: string };
	/** «↓ 12 Мбит/с ↑ 1 Мбит/с». */
	traffic?: string;
	/** Активный узел; на телефоне не показывается. */
	node?: string;
}

export interface TunnelColumn {
	id: 'type' | 'server' | 'node' | 'state' | 'traffic';
	label: string;
	sortKey?: string;
}
