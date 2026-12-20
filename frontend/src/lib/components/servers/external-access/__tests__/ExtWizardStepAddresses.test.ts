// Шаг «Адреса» мастера: состояние ошибки у поля прямого адреса Telegram и
// подсказка порта источника (пусто — порт диспетчера).
import type { ComponentProps } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { createInitialWizardDraft, validateKeenDNSLabelClient } from '../externalAccessModel';
import ExtWizardStepAddresses from '../ExtWizardStepAddresses.svelte';

vi.mock('$lib/api/client', () => ({ api: { checkXrayRealityDest: vi.fn(), getXrayReality: vi.fn() } }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

afterEach(cleanup);

type Props = ComponentProps<typeof ExtWizardStepAddresses>;

function props(over: Partial<Props> = {}): Props {
	return {
		draft: createInitialWizardDraft({}, 'tgwebproxy'),
		isRealityOnly: false, isTgDirectOnly: false, usesReality: false,
		wantXray: false, wantTgWeb: false, wantTgDirect: false,
		detectedMtprotoWhiteIP: '', keenDNSBaseDomain: '', keenDNSBaseIsDirect: true, detectedMtprotoDirectDomain: '',
		keendnsInfo: null, keendnsAvailable: false, keendnsValidation: validateKeenDNSLabelClient('connect'),
		keendnsLabelConflict: '', previewKeenDNSFqdn: '', compatibleKeenDNSPublications: [],
		realityState: null, realityPort: 2053, realityTransport: 'tcp', realityDest: 'www.microsoft.com:443',
		realityServerName: '', realityPublicHost: '', showAdvancedAddresses: false,
		onsetkeendnsmode: vi.fn(), onapplypublication: vi.fn(), onsynckeendns: vi.fn(),
		...over,
	};
}

describe('ExtWizardStepAddresses', () => {
	it('облачный KeenDNS в прямом адресе Telegram — поле в состоянии ошибки с причиной', () => {
		const draft = { ...createInitialWizardDraft({}, 'tgwebproxy'), directHost: 'home.keenetic.pro' };
		render(ExtWizardStepAddresses, {
			props: props({ draft, isTgDirectOnly: true, wantTgDirect: true, isDirectHostCloudKeenDNS: true, effectiveDirectHost: 'home.keenetic.pro' }),
		});
		const host = screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_tg_direct_host_label());
		expect(host.closest('.field')?.classList.contains('has-error')).toBe(true);
		expect(screen.getByText(m.servers_ext_wiz_s3_cloud_host_error({ domain: 'home.keenetic.pro' }))).toBeTruthy();
	});

	it('без облачного хоста ошибки у поля нет', () => {
		render(ExtWizardStepAddresses, { props: props({ isTgDirectOnly: true, wantTgDirect: true }) });
		const host = screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_tg_direct_host_label());
		expect(host.closest('.field')?.classList.contains('has-error')).toBe(false);
	});

	it('порт источника: пусто — подсказкой порт диспетчера', () => {
		const draft = {
			...createInitialWizardDraft({}, 'xray'),
			connectionWay: 'external_https' as const, keendnsMode: 'manual' as const, originPort: 0, dispatcherPort: 9443,
		};
		render(ExtWizardStepAddresses, { props: props({ draft, wantXray: true }) });
		const port = screen.getByLabelText<HTMLInputElement>(m.servers_wizard_result_param_port());
		expect(port.value).toBe('');
		expect(port.placeholder).toBe('9443');
	});
});
