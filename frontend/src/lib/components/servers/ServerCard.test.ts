import { describe, it, expect, vi } from 'vitest';
import { render, waitFor } from '@testing-library/svelte';
import type { WireguardServer } from '$lib/types';

vi.mock('$lib/api/client', () => ({
	api: { getWANIP: vi.fn().mockResolvedValue('198.51.100.7') },
}));

import ServerCard from './ServerCard.svelte';

const server: WireguardServer = {
	id: 'Wireguard0',
	interfaceName: 'nwg0',
	description: 'Wireguard VPN Server',
	status: 'up',
	connected: true,
	mtu: 1324,
	address: '10.9.0.1',
	mask: '255.255.255.0',
	publicKey: 'S0',
	listenPort: 51820,
	peers: [],
	keenDnsDomain: 'router.keenetic.link',
};

describe('ServerCard: KeenDNS', () => {
	// Через облако имя в .conf не попадает: подсказка — внешний IP, ссылка остаётся.
	for (const [keenDnsDirect, placeholder] of [
		[true, 'router.keenetic.link'],
		[undefined, '198.51.100.7'],
	] as const) {
		it(`прямой доступ: ${!!keenDnsDirect}`, async () => {
			const { container } = render(ServerCard, { props: { server: { ...server, keenDnsDirect } } });
			await waitFor(() =>
				expect(container.querySelector<HTMLInputElement>('.endpoint-input')?.placeholder).toBe(placeholder),
			);
			expect(container.querySelector('.keendns-link')?.getAttribute('href')).toBe('https://router.keenetic.link');
		});
	}
});
