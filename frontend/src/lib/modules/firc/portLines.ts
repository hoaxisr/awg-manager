// Порты SOCKS5/HTTP словами: открыт порт или нет, говорит только состояние туннеля (`live.inbounds`).
import { m } from '$lib/i18n';
import { withoutUrls } from './errors';
import { same } from './tunnelSame';
import type { TunnelConfig, TunnelInbound, TunnelLive } from './tunnelTypes';

const STATES: Record<string, () => string> = {
	up: m.m_firc_port_up,
	starting: m.m_firc_port_starting,
	busy: m.m_firc_port_busy,
	off: m.m_firc_port_closed,
	'no-node': m.m_firc_port_no_node,
	'not-lan': m.m_firc_port_not_lan,
	'no-address': m.m_firc_port_no_address,
};

export interface PortLine {
	port: number;
	text: string;
	why?: string;
}

export function portLines(shown: TunnelInbound[], saved: TunnelConfig, live: TunnelLive | undefined): PortLine[] {
	return shown.map((b) => {
		const { port } = b;
		if (!saved.inbounds?.some((s) => same(s, b))) return { port, text: m.m_firc_port_unsaved() };
		if (!saved.enable) return { port, text: m.m_firc_port_off() };
		const state = live?.inbounds?.find((x) => x.port === port);
		if (!state) return { port, text: m.m_firc_port_unknown() };
		return {
			port,
			text: STATES[state.state]?.() ?? state.state,
			why: state.why ? withoutUrls(state.why) : undefined,
		};
	});
}
