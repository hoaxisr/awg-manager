import { describe, it, expect, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import type { EgressOption } from '$lib/types/serverWizard';
import ExtWizardStepEgress from '../ExtWizardStepEgress.svelte';
import { EXTERNAL_ACCESS_LABELS } from '../connectionLabels';
import { createInitialWizardDraft } from '../externalAccessModel';

const REASON = 'Текущий выход недоступен — выберите другой (Выход по правилам AWGM Route больше не поддерживается)';

describe('ExtWizardStepEgress: снятый выход «По правилам роутера»', () => {
	it('выбрать нельзя; у сервера с сохранённым выходом — причина', () => {
		const router: EgressOption = {
			id: 'firc:router', name: 'По правилам роутера', iface: 'router', kind: 'router_outbound', owner: 'firc',
			available: false, current: true, unavailable_reason: REASON, supports_tcp: true, supports_udp: true, generation: 1,
		};
		const draft = createInitialWizardDraft({});
		draft.selectedKind = 'xray';
		draft.upstreamDevice = 'firc:router';
		render(ExtWizardStepEgress, {
			props: {
				draft, wantXray: true, wantTg: false, egressValidation: { valid: false, reason: REASON },
				currentXrayEgressOption: router, currentTgEgressOption: undefined,
				xrayEgressCategory: 'router', tgEgressCategory: 'direct', xrayTunnelOptions: [], tgTunnelOptions: [],
				onselectxraycategory: vi.fn(), onselecttgcategory: vi.fn(), onselectxrayegress: vi.fn(), onselecttgegress: vi.fn(),
			},
		});
		expect(screen.queryByText(EXTERNAL_ACCESS_LABELS.egressFirc)).toBeNull();
		expect(screen.getAllByText(REASON)).toHaveLength(1);
	});
});
