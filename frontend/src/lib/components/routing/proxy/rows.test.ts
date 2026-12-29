import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { moreNodes, nodeRow } from './rows';

describe('строки карточки прокси', () => {
	// Мутации: выбросить скорость или задержку; писать «0 мс» вместо ничего.
	it('says delay and speed of a node, whatever is known', () => {
		expect(nodeRow('NL', 41.4, 186.2)).toEqual({
			dot: 'success',
			title: 'NL',
			note: `${m.m_proxy_ms({ ms: 41 })}, ${m.m_proxy_mbps({ mbps: 186 })}`,
		});
		expect(nodeRow('NL', 0).note).toBe(m.m_proxy_ms({ ms: 0 }));
		expect(nodeRow('NL', null, 0).note).toBeUndefined();
		expect(moreNodes(12)).toEqual({ note: m.m_proxy_reserve({ count: 12 }) });
	});
});
