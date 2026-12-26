import { describe, expect, it } from 'vitest';
import type { CheckState, Tunnel, TunnelState } from '$lib/api/tunnels';
import { m } from '$lib/i18n';
import { tunnelStatus } from './tunnelState';

const tunnel = (state: TunnelState, check: CheckState, stale = false) => ({ state, stale, check: { state: check } }) as Tunnel;
const CHECKS: CheckState[] = ['off', 'paused', 'waiting', 'ok', 'failing', 'down'];

describe('tunnelStatus', () => {
	it('tunnel_status_table', () => {
		// [состояние, надпись, тон, надпись и тон при check.state === 'down']
		const rows: [TunnelState, () => string, string, (() => string)?, string?][] = [
			['running', m.tunnel_state_up, 'success', m.tunnel_state_no_link, 'error'],
			['starting', m.tunnel_state_connecting, 'warning', m.tunnel_state_no_link, 'error'],
			['stopped', m.tunnel_state_off, 'muted'],
			['error', m.tunnel_state_error, 'error'],
			['external', m.tunnel_state_external, 'warning'],
		];
		for (const [state, text, tone, downText, downTone] of rows) {
			for (const check of CHECKS) {
				const s = tunnelStatus(tunnel(state, check));
				const down = check === 'down' && downText;
				expect([state, check, s.text(), s.tone]).toEqual([state, check, down ? downText() : text(), down ? downTone : tone]);
				expect(s.note).toBeUndefined();
			}
		}
	});

	it('stale adds a note, the state stays', () => {
		const s = tunnelStatus(tunnel('running', 'ok', true));
		expect([s.text(), s.note?.()]).toEqual([m.tunnel_state_up(), m.tunnel_state_not_applied()]);
	});
});
