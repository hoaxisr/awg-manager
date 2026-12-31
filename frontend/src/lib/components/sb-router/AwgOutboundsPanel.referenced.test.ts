import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { awgTags } from '$lib/stores/awgTags';
import { notifications } from '$lib/stores/notifications';
import { outboundReferenced } from '$lib/stores/outboundReferenced';
import AwgOutboundsPanel from './AwgOutboundsPanel.svelte';

afterEach(() => {
	outboundReferenced.close();
	vi.restoreAllMocks();
});

it('удаление занятого выхода AWG открывает окно «используется»', async () => {
	awgTags.applyMutationResponse([{ tag: 'awg-nl', label: 'NL', kind: 'managed', iface: 'opkgtun0' }]);
	const details = { tunnelId: 'awg-nl', deviceProxy: false, routerRules: null, routerOther: null, singboxTunnels: ['b'] };
	vi.spyOn(api, 'deleteAWGOutbound').mockRejectedValue(
		Object.assign(new Error('tunnel_referenced'), { details }),
	);
	const error = vi.spyOn(notifications, 'error');
	render(AwgOutboundsPanel);
	await fireEvent.click(screen.getByRole('button', { name: m.sb_router_outbounds_delete_aria({ tag: 'awg-nl' }) }));
	await fireEvent.click(screen.getAllByRole('button', { name: new RegExp(m.common_delete()) }).at(-1)!);
	await vi.waitFor(() => expect(get(outboundReferenced)?.details).toEqual(details));
	expect(error).not.toHaveBeenCalled();
});
