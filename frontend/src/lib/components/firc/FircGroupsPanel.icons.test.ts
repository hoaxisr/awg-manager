import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { writable } from 'svelte/store';
import { m } from '$lib/i18n';
import { invalidateResource } from '$lib/stores/storeRegistry';
import type { CatalogPreset } from '$lib/types';
import type { FircGroup } from '$lib/types/firc';
import { clearFircGroupsDraft } from '$lib/stores/fircDraft';
import FircGroupsPanel from './FircGroupsPanel.svelte';

const { api } = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn>> = {};
	return {
		api: new Proxy(fns, {
			get: (t, key: string) => (t[key] ??= vi.fn(async () => [])),
		}),
	};
});

vi.mock('$lib/api/client', () => ({ api }));

vi.mock('$lib/stores/presets', () => {
	const catalog: CatalogPreset[] = [
		{
			id: 'youtube',
			name: 'YouTube',
			category: 'media',
			iconSlug: 'youtube',
			origin: 'builtin',
			engines: {
				singbox: {
					action: 'route',
					ruleSets: [
						{
							tag: 'youtube',
							url: 'https://example.com/srs/youtube.srs',
						},
					],
				},
			},
		},
	];
	return {
		presetCatalog: writable(catalog),
		loadPresetCatalog: vi.fn().mockResolvedValue(undefined),
	};
});

vi.mock('$lib/stores/firc', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/stores/firc')>();
	return {
		...actual,
		reloadFircAll: vi.fn().mockResolvedValue(undefined),
	};
});

const seedGroups: FircGroup[] = [
	{
		id: 'g-custom',
		name: 'CustomGroup',
		interface: ['nwg0'],
		enable: true,
		iconUrl: 'https://example.com/custom.png',
		devices: { allow: [], deny: [] },
		resolve: { tunnel: true, server: '' },
		list: null,
		rules: [{ id: 'r1', type: 'domain', rule: 'example.com', enable: true }],
	},
	{
		id: 'g-srs',
		name: 'Видеопоток',
		interface: ['nwg0'],
		enable: true,
		devices: { allow: [], deny: [] },
		resolve: { tunnel: true, server: '' },
		list: {
			url: 'https://example.com/srs/youtube.srs',
			interval: 86400,
			lastUpdate: 0,
			rulesTotal: 10,
			rules: 10,
		},
		rules: [],
	},
];

beforeEach(() => {
	localStorage.clear();
	sessionStorage.clear();
	clearFircGroupsDraft();
	vi.clearAllMocks();

	api.fircGetGroups.mockImplementation(async () => structuredClone(seedGroups));
	api.fircGetGroupsState.mockImplementation(async () => ({ groups: {} }));
	api.fircGetInterfaces.mockImplementation(async () => [
		{ id: 'nwg0', name: 'Финляндия', role: 'tunnel', up: true },
	]);
	api.fircGetTunnelsState.mockImplementation(async () => []);
	api.fircGetHosts.mockImplementation(async () => []);
	api.fircGetPolicies.mockImplementation(async () => []);
	api.fircGetResolvers.mockImplementation(async () => []);
	api.fircGetExt.mockImplementation(async () => ({
		proxyGroups: [],
		keenDnsCloud: { enabled: false, proxyGroupId: '', interfaces: [] },
		serverRouting: { enabledServers: [] },
	}));
	api.fircGetGroupListRules.mockImplementation(async () => ({
		total: 0,
		matched: 0,
		offset: 0,
		rules: [],
	}));
	api.fircGetListCatalog.mockImplementation(async () => ({ sources: [] }));
	api.fircSetGroupIcon.mockImplementation(async (groupId: string, iconUrl: string) => ({
		groupId,
		iconUrl,
	}));
	api.fircSaveGroups.mockImplementation(async (groups: FircGroup[]) => ({
		groups: groups.map((g) => ({
			...g,
			iconUrl: g.iconUrl ? g.iconUrl : undefined,
		})),
	}));
});

afterEach(() => {
	cleanup();
	clearFircGroupsDraft();
});

describe('FircGroupsPanel group icons support', () => {
	it('renders ServiceIcon in list view and applies direct card icon change immediately without dirtying panel', async () => {
		localStorage.setItem('awgm.firc.groupView', 'list');
		const { container } = render(FircGroupsPanel);
		await screen.findByText('CustomGroup');

		const customBtn = await screen.findByRole('button', {
			name: m.firc_groups_icon_pick_aria({ name: 'CustomGroup' }),
		});
		const customImg = customBtn.querySelector('img') as HTMLImageElement;
		expect(customImg).not.toBeNull();
		expect(customImg.src).toContain('https://example.com/custom.png');

		const srsBtn = await screen.findByRole('button', {
			name: m.firc_groups_icon_pick_aria({ name: 'Видеопоток' }),
		});
		await fireEvent.click(srsBtn);

		const tabs = await screen.findAllByRole('tab');
		await fireEvent.click(tabs[1]);

		const urlInput = await screen.findByPlaceholderText('https://example.com/icon.png');
		await fireEvent.input(urlInput, { target: { value: 'https://cdn.example/video.png' } });

		const applyBtn = await screen.findByRole('button', { name: m.common_apply() });
		await fireEvent.click(applyBtn);

		await waitFor(() => {
			expect(api.fircSetGroupIcon).toHaveBeenCalledWith('g-srs', 'https://cdn.example/video.png');
		});

		await waitFor(() => {
			const updatedImg = srsBtn.querySelector('img') as HTMLImageElement;
			expect(updatedImg).not.toBeNull();
			expect(updatedImg.src).toContain('https://cdn.example/video.png');
		});

		expect(screen.queryByRole('button', { name: m.firc_groups_save_changes() })).toBeNull();
		expect(container.querySelector('.firc-staging-banner')).toBeNull();
	});

	it('renders clickable ServiceIcon in compact grid view and supports resetting icon', async () => {
		localStorage.setItem('awgm.firc.groupView', 'grid');
		render(FircGroupsPanel);
		await screen.findByText('CustomGroup');

		const pickBtn = await screen.findByRole('button', {
			name: m.firc_groups_icon_pick_aria({ name: 'CustomGroup' }),
		});
		await fireEvent.click(pickBtn);

		const resetBtn = await screen.findByRole('button', { name: m.dns_routes_icon_reset() });
		await fireEvent.click(resetBtn);

		await waitFor(() => {
			expect(api.fircSetGroupIcon).toHaveBeenCalledWith('g-custom', '');
		});
		await waitFor(() => {
			expect(pickBtn.querySelector('img')).toBeNull();
		});
	});

	it('allows changing and clearing group icon inside Group Settings modal and submits explicit iconUrl', async () => {
		localStorage.setItem('awgm.firc.groupView', 'list');
		render(FircGroupsPanel);
		await screen.findByText('CustomGroup');

		const settingsBtns = await screen.findAllByTitle(m.firc_groups_settings_tip());
		await fireEvent.click(settingsBtns[0]);

		const iconSrc = document.body.querySelector('.icon-form-group .icon-meta .icon-src') as HTMLElement;
		expect(iconSrc).not.toBeNull();
		expect(iconSrc.tagName).toBe('DIV');
		expect(iconSrc.textContent).toContain('example.com');
		expect(iconSrc.getAttribute('title')).toBe('https://example.com/custom.png');

		const changeIconBtn = await screen.findByRole('button', {
			name: m.routing_ip_card_change_icon(),
		});
		await fireEvent.click(changeIconBtn);

		const resetBtn = await screen.findByRole('button', { name: m.dns_routes_icon_reset() });
		await fireEvent.click(resetBtn);

		await waitFor(() => {
			expect(iconSrc.textContent?.trim()).toBe(m.routing_ip_icon_auto());
		});

		const applyModalBtn = await screen.findByRole('button', { name: m.common_apply() });
		await fireEvent.click(applyModalBtn);

		const saveAllBtn = await screen.findByRole('button', { name: m.firc_groups_save_changes() });
		await fireEvent.click(saveAllBtn);

		await waitFor(() => {
			expect(api.fircSaveGroups).toHaveBeenCalledTimes(1);
		});
		const savedPayload = api.fircSaveGroups.mock.calls[0][0] as FircGroup[];
		const savedCustom = savedPayload.find((g) => g.id === 'g-custom');
		expect(savedCustom?.iconUrl).toBe('');
	});

	it('allows picking an icon when creating a new group via Group Create modal', async () => {
		localStorage.setItem('awgm.firc.groupView', 'list');
		render(FircGroupsPanel);
		await screen.findByText('CustomGroup');

		const addGroupBtn = await screen.findByRole('button', { name: m.firc_groups_add_group() });
		await fireEvent.click(addGroupBtn);

		const iconSrc = document.body.querySelector('.icon-form-group .icon-meta .icon-src') as HTMLElement;
		expect(iconSrc.textContent?.trim()).toBe(m.routing_ip_icon_auto());

		const pickIconBtn = await screen.findByRole('button', { name: m.routing_ip_icon_choose() });
		await fireEvent.click(pickIconBtn);

		const tabs = await screen.findAllByRole('tab');
		await fireEvent.click(tabs[1]);

		const urlInput = await screen.findByPlaceholderText('https://example.com/icon.png');
		await fireEvent.input(urlInput, { target: { value: 'https://cdn.example/new.png' } });

		const applyPickerBtn = await screen.findByRole('button', { name: m.common_apply() });
		await fireEvent.click(applyPickerBtn);

		await waitFor(() => {
			expect(iconSrc.textContent).toContain('cdn.example');
		});

		const nameInput = await screen.findByLabelText(m.firc_groups_form_name());
		await fireEvent.input(nameInput, { target: { value: 'MyNewGroup' } });

		const createBtn = await screen.findByRole('button', { name: m.firc_groups_modal_create_btn() });
		await fireEvent.click(createBtn);

		const saveAllBtn = await screen.findByRole('button', { name: m.firc_groups_save_changes() });
		await fireEvent.click(saveAllBtn);

		await waitFor(() => {
			expect(api.fircSaveGroups).toHaveBeenCalledTimes(1);
		});
		const savedPayload = api.fircSaveGroups.mock.calls[0][0] as FircGroup[];
		const created = savedPayload.find((g) => g.name === 'MyNewGroup');
		expect(created?.iconUrl).toBe('https://cdn.example/new.png');
	});

	it('ignores stale loadAll and out-of-order fircSetGroupIcon responses on card icon updates', async () => {
		localStorage.setItem('awgm.firc.groupView', 'list');
		render(FircGroupsPanel);
		await screen.findByText('CustomGroup');
		await waitFor(() => expect(api.fircGetExt).toHaveBeenCalledTimes(1));
		await new Promise((r) => setTimeout(r, 0));

		let resolveReload: ((groups: FircGroup[]) => void) | undefined;
		api.fircGetGroups.mockImplementationOnce(
			() =>
				new Promise<FircGroup[]>((resolve) => {
					resolveReload = resolve;
				}),
		);
		invalidateResource('firc');
		await waitFor(() => expect(typeof resolveReload).toBe('function'));

		let resolveFirstIcon!: (v: { groupId: string; iconUrl: string }) => void;
		let resolveSecondIcon!: (v: { groupId: string; iconUrl: string }) => void;
		api.fircSetGroupIcon
			.mockImplementationOnce(
				() =>
					new Promise<{ groupId: string; iconUrl: string }>((resolve) => {
						resolveFirstIcon = resolve;
					}),
			)
			.mockImplementationOnce(
				() =>
					new Promise<{ groupId: string; iconUrl: string }>((resolve) => {
						resolveSecondIcon = resolve;
					}),
			);

		const pickBtn = await screen.findByRole('button', {
			name: m.firc_groups_icon_pick_aria({ name: 'CustomGroup' }),
		});
		await fireEvent.click(pickBtn);
		await fireEvent.click((await screen.findAllByRole('tab'))[1]);
		await fireEvent.input(await screen.findByPlaceholderText('https://example.com/icon.png'), {
			target: { value: 'https://cdn.example/first.png' },
		});
		await fireEvent.click(await screen.findByRole('button', { name: m.common_apply() }));

		await fireEvent.click(pickBtn);
		await fireEvent.click((await screen.findAllByRole('tab'))[1]);
		await fireEvent.input(await screen.findByPlaceholderText('https://example.com/icon.png'), {
			target: { value: 'https://cdn.example/second.png' },
		});
		await fireEvent.click(await screen.findByRole('button', { name: m.common_apply() }));

		resolveSecondIcon({ groupId: 'g-custom', iconUrl: 'https://cdn.example/second.png' });
		await waitFor(() => {
			expect((pickBtn.querySelector('img') as HTMLImageElement)?.src).toContain(
				'https://cdn.example/second.png',
			);
		});

		resolveFirstIcon({ groupId: 'g-custom', iconUrl: 'https://cdn.example/first.png' });
		resolveReload!(structuredClone(seedGroups));

		await new Promise((r) => setTimeout(r, 20));
		expect((pickBtn.querySelector('img') as HTMLImageElement)?.src).toContain(
			'https://cdn.example/second.png',
		);
		expect(screen.queryByRole('button', { name: m.firc_groups_save_changes() })).toBeNull();
	});

	it('reconciles with server via loadAll if saveAllChanges completes while fircSetGroupIcon is in flight', async () => {
		localStorage.setItem('awgm.firc.groupView', 'list');
		render(FircGroupsPanel);
		await screen.findByText('CustomGroup');
		await waitFor(() => expect(api.fircGetExt).toHaveBeenCalledTimes(1));

		const settingsBtns = await screen.findAllByTitle(m.firc_groups_settings_tip());
		await fireEvent.click(settingsBtns[0]);
		const nameInput = await screen.findByLabelText(m.firc_groups_form_name());
		await fireEvent.input(nameInput, { target: { value: 'RenamedGroup' } });
		await fireEvent.click(await screen.findByRole('button', { name: m.common_apply() }));

		let resolveIcon!: (v: { groupId: string; iconUrl: string }) => void;
		api.fircSetGroupIcon.mockImplementationOnce(
			() =>
				new Promise<{ groupId: string; iconUrl: string }>((resolve) => {
					resolveIcon = resolve;
				}),
		);

		const pickBtn = await screen.findByRole('button', {
			name: m.firc_groups_icon_pick_aria({ name: 'RenamedGroup' }),
		});
		await fireEvent.click(pickBtn);
		await fireEvent.click((await screen.findAllByRole('tab'))[1]);
		await fireEvent.input(await screen.findByPlaceholderText('https://example.com/icon.png'), {
			target: { value: 'https://cdn.example/late.png' },
		});
		await fireEvent.click(await screen.findByRole('button', { name: m.common_apply() }));
		await waitFor(() => expect(api.fircSetGroupIcon).toHaveBeenCalledTimes(1));

		api.fircSaveGroups.mockResolvedValueOnce({
			groups: [{ ...seedGroups[0], name: 'RenamedGroup', iconUrl: '' }, seedGroups[1]],
		});
		api.fircGetGroups.mockResolvedValueOnce([
			{ ...seedGroups[0], name: 'RenamedGroup', iconUrl: 'https://cdn.example/server-wins.png' },
			seedGroups[1],
		]);

		await fireEvent.click(await screen.findByRole('button', { name: m.firc_groups_save_changes() }));
		await waitFor(() => expect(api.fircSaveGroups).toHaveBeenCalledTimes(1));
		await waitFor(() => {
			expect(screen.queryByRole('button', { name: m.firc_groups_save_changes() })).toBeNull();
		});

		resolveIcon({ groupId: 'g-custom', iconUrl: 'https://cdn.example/late.png' });

		await waitFor(() => expect(api.fircGetGroups).toHaveBeenCalledTimes(2));
		await waitFor(() => {
			expect((pickBtn.querySelector('img') as HTMLImageElement)?.src).toContain(
				'https://cdn.example/server-wins.png',
			);
		});
		expect(screen.queryByRole('button', { name: m.firc_groups_save_changes() })).toBeNull();
	});
});
