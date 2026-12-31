// Строки раздела «Туннели компонентов»: порядок, поиск и что в ячейках.
import type { ModuleTunnel } from '$lib/api/moduleTunnels';
import { m } from '$lib/i18n';
import { moduleCheckCell, moduleTunnelStatus } from '$lib/utils/moduleTunnelState';
import { applyDirection, compareString } from '$lib/utils/tunnelTableSort';
import { matchQuery } from '../tunnelPageSelectors';
import type { TunnelRowView } from '../table/types';
import { rateText, TONE } from './awgRows';

export const moduleTunnelHref = (id: string) => `/tunnels/module/${encodeURIComponent(id)}`;

export function sortFilterModule(list: ModuleTunnel[], query: string, asc: boolean): ModuleTunnel[] {
	return list
		.filter((t) => matchQuery([t.name, t.kind, t.interface, t.id], query))
		.sort((a, b) => applyDirection(compareString(a.name, b.name) || compareString(a.id, b.id), asc));
}

/** Как у туннелей ядра: у неработающего без счётчиков показывать нечего. */
export function moduleTraffic(t: ModuleTunnel, counted?: { rxTotal: number; txTotal: number }): string | undefined {
	const rx = counted?.rxTotal ?? t.rx;
	const tx = counted?.txTotal ?? t.tx;
	if (rx === undefined || tx === undefined || (!rx && !tx && t.state !== 'running')) return undefined;
	return rateText(rx, tx);
}

export interface ModuleRowView {
	busy: Record<string, boolean>;
	/** Заголовок компонента на языке панели. */
	title(module: string): string;
	toggle(t: ModuleTunnel): void;
}

export function moduleRows(list: ModuleTunnel[], view: ModuleRowView): TunnelRowView[] {
	return list.map((t) => {
		const title = view.title(t.module);
		const st = moduleTunnelStatus(t, title);
		const down = t.moduleState !== 'running';
		return {
			key: t.id,
			name: t.name,
			href: moduleTunnelHref(t.id),
			toggle: {
				checked: t.enabled ?? false,
				mixed: t.enabled === undefined,
				busy: view.busy[t.id],
				disabled: down || view.busy[t.id],
				title: down ? m.tunnels_module_down({ name: title }) : undefined,
				onchange: () => view.toggle(t),
			},
			type: t.kind,
			typeSub: m.tunnels_module_component({ name: title }),
			state: { label: st.text, tone: TONE[st.tone] ?? 'muted', sub: st.sub, action: st.action },
			cells: { check: moduleCheckCell(t) ?? '' },
			traffic: moduleTraffic(t),
		};
	});
}
