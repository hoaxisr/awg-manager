import '@testing-library/jest-dom/vitest';
import { render, screen } from '@testing-library/svelte';
import { expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { awgTags } from '$lib/stores/awgTags';
import { singboxTunnels } from '$lib/stores/singbox';
import { tunnels, type TunnelsSnapshot } from '$lib/stores/tunnels';
import CascadeBadge from './CascadeBadge.svelte';

function show(status: string) {
	awgTags.applyMutationResponse([{ tag: 'awg-nl', label: 'Нидерланды', kind: 'managed', iface: 'opkgtun0' }]);
	singboxTunnels.applyMutationResponse([]);
	tunnels.applyMutationResponse({
		tunnels: [{ interfaceName: 'opkgtun0', status }],
		system: [],
		external: [],
	} as unknown as TunnelsSnapshot);
	render(CascadeBadge, { detour: 'awg-nl' });
	return screen.getByText(m.singbox_via_badge({ name: 'Нидерланды' })).closest('.badge')!;
}

it('живой выход — обычная метка', () => {
	const badge = show('running');
	expect(badge).not.toHaveClass('variant-warning');
	expect(badge).toHaveAttribute('title', m.singbox_via_badge_title());
});

it('неработающий выход — жёлтая метка с объяснением', () => {
	const badge = show('stopped');
	expect(badge).toHaveClass('variant-warning');
	expect(badge).toHaveAttribute('title', m.singbox_via_badge_down({ name: 'Нидерланды' }));
});
