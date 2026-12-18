import { describe, expect, it } from 'vitest';
import { render } from '@testing-library/svelte';
import WarpAutopilotBadge from './WarpAutopilotBadge.svelte';

describe('WarpAutopilotBadge', () => {
	it('ведёт на вкладку «Автопилот» страницы «Бесплатные VPN»', () => {
		const { container } = render(WarpAutopilotBadge, { autopilot: { profileId: 'p1', state: 'ok' } });
		expect(container.querySelector('a')?.getAttribute('href')).toBe('/free-vpn?tab=autopilot');
	});
});
