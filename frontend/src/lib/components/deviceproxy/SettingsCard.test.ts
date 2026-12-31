import { describe, expect, it } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import SettingsCard from './SettingsCard.svelte';
import { GENERAL_RULES_OUTBOUND } from '$lib/types';

// Ограничение режима видно там, где его выбирают, — в обеих раскладках.
describe('SettingsCard: подсказка «по общим правилам»', () => {
	it.each([
		{ embedded: true, selectedOutbound: GENERAL_RULES_OUTBOUND, shown: true },
		{ embedded: false, selectedOutbound: GENERAL_RULES_OUTBOUND, shown: true },
		{ embedded: true, selectedOutbound: 'direct', shown: false },
		{ embedded: false, selectedOutbound: 'direct', shown: false },
	])('embedded=$embedded, выход $selectedOutbound', ({ embedded, selectedOutbound, shown }) => {
		render(SettingsCard, {
			props: {
				config: {
					enabled: true,
					listenAll: true,
					listenInterface: '',
					port: 1099,
					auth: { enabled: false, username: '', password: '' },
					selectedOutbound,
				},
				outbounds: [{ tag: 'direct', kind: 'direct', label: 'Direct (WAN)', detail: '' }],
				bridgeInterfaces: [],
				onSaved: () => {},
				embedded,
			},
		});
		expect(screen.queryByText(/Настройка «Global» движка на такой прокси не действует/) !== null).toBe(shown);
		expect(screen.queryByText('Применяется при запуске sing-box') !== null).toBe(!shown);
	});
});
