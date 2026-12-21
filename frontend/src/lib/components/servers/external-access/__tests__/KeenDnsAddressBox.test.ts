import { describe, expect, it, vi } from 'vitest';
import { createRawSnippet } from 'svelte';
import { render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { KeenDNSDiscovery } from '$lib/types/serverWizard';
import { validateKeenDNSLabelClient } from '../externalAccessModel';
import KeenDnsAddressBox from '../KeenDnsAddressBox.svelte';
import boxSource from '../KeenDnsAddressBox.svelte?raw';
import { ruleFor } from '$lib/test-utils/cssRules';

function mount(label: string, labelConflict = '') {
	render(KeenDnsAddressBox, {
		props: {
			variant: 'direct', mode: 'create', label, labelConflict,
			keendnsInfo: {
				state: 'ready', enabled: true, domain: 'home.example.keenetic.pro', mode: 'direct',
				cert_ok: true, publications: [], wan_ip_private: false,
			} satisfies KeenDNSDiscovery,
			keendnsAvailable: true, validation: validateKeenDNSLabelClient(label),
			previewFqdn: `${label}.home.example.keenetic.pro`, publications: [],
			onsetmode: vi.fn(), onapplypublication: vi.fn(), onsync: vi.fn(),
			manual: createRawSnippet(() => ({ render: () => '<i></i>' })),
		},
	});
	return screen.queryByText(m.servers_ext_wiz_kd_preview_direct(), { exact: false });
}

// Мутации: показывать «адрес будет создан» при конфликте или негодной метке.
describe('KeenDnsAddressBox: «адрес будет создан»', () => {
	it('при конфликте метки строки нет, ошибка есть', () => {
		expect(mount('connect', 'Метка занята')).toBeNull();
		expect(screen.getByText('Метка занята')).not.toBeNull();
	});
	it('при негодной метке строки нет', () => {
		expect(mount('-bad-')).toBeNull();
	});
	it('при годной свободной метке строка есть', () => {
		expect(mount('connect')).not.toBeNull();
	});
});

// Длинный суффикс не растит поле выше 40px: одна строка, многоточие, полный — в title.
describe('KeenDnsAddressBox: суффикс домена', () => {
	it('одна строка с многоточием, affix может сжиматься', () => {
		mount('connect');
		const suffix = document.querySelector('.kd-suffix');
		expect(suffix?.getAttribute('title')).toBe('.home.example.keenetic.pro');
		const rule = ruleFor(boxSource, '.kd-suffix', suffix);
		expect(rule).toMatch(/white-space:\s*nowrap/);
		expect(rule).toMatch(/text-overflow:\s*ellipsis/);
		expect(rule).toMatch(/overflow:\s*hidden/);
		const affix = ruleFor(boxSource, '.keendns-creator :global(.affix.suffix)', suffix?.closest('.affix'));
		expect(affix).toMatch(/min-width:\s*0/);
		expect(affix).not.toMatch(/overflow-wrap/);
	});
});
