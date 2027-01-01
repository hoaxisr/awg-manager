<!-- Окно клиента: новый или правка. Поля берутся один раз при открытии — перечитывание под окном ввод не трогает. -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import { Dropdown, Input } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { ApiError } from '$lib/api/core';
	import { m } from '$lib/i18n';
	import { failureText, reasonText } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';
	import { addPeer, editPeer, getPeerOptions } from './api';
	import { elsewhere, errorAt } from './fields';
	import { isPreset, presetList, routesOf, sameNets, type Routes } from './peerRoutes';
	import type { PeerOptions, PeerPatch, PeerSignature, PeerView } from './types';

	interface Props {
		server: string;
		/** Нет — новый клиент. */
		peer?: PeerView;
		/** Обычный WireGuard: сигнатуры у клиента нет. */
		wireguard?: boolean;
		onclose: () => void;
		onsaved: () => void;
	}

	let { server, peer, wireguard = false, onclose, onsaved }: Props = $props();

	const lines = (list: string[]) => list.join('\n');
	const entries = (text: string) => text.split(/[\s,;]+/).filter(Boolean);

	const start = untrack(() => ({
		name: peer?.name ?? '',
		address: peer?.address ?? '',
		dns: lines(peer?.dns ?? []),
		routes: routesOf(peer?.allowedIps ?? []),
		allowed: lines(peer?.allowedIps ?? []),
		nets: lines(peer?.remoteSubnets ?? []),
	}));
	let name = $state(start.name);
	let address = $state(start.address);
	let dns = $state(start.dns);
	/** Пункт при открытии: готовый список узнаётся по ответу модуля. */
	let opened = $state(start.routes);
	let routes = $state(start.routes);
	let picked = false;
	/** Подставленный адрес в запрос не идёт: свободный модуль возьмёт сам. */
	let typed = $state(false);
	let options = $state.raw<PeerOptions>();
	let refused = $state('');
	let allowed = $state(start.allowed);
	let nets = $state(start.nets);
	const request = new Request();

	onMount(async () => {
		try {
			options = await getPeerOptions(server, entries(start.dns));
		} catch (e) {
			refused = reasonText(e);
			return;
		}
		if (!peer && !typed) address = options.address ?? '';
		if (peer) opened = routesOf(peer.allowedIps, options);
		if (!picked) routes = opened;
	});

	const routeOptions = $derived.by(() => {
		const preset = (value: Routes, label: string) => ({
			value,
			label,
			disabled: !options,
			description: options ? undefined : refused || m.m_awgserver_conf_loading(),
		});
		return [
			{ value: 'all' as Routes, label: m.m_awgserver_routes_all() },
			preset('home', m.m_awgserver_routes_home()),
			preset('except', m.m_awgserver_routes_except()),
			{ value: 'own' as Routes, label: m.m_awgserver_routes_own() },
		];
	});

	const fields = $derived({
		name: name.trim(),
		address: peer || typed ? address.trim() || undefined : undefined,
		dns: entries(dns),
		/** У готового пункта список берётся при сохранении. */
		allowedIps: routes === 'own' ? entries(allowed) : [],
		remoteSubnets: entries(nets),
	});
	const touched = $derived(
		name !== start.name || (peer ? address !== start.address : typed) || dns !== start.dns || nets !== start.nets || routes !== opened || allowed !== start.allowed,
	);
	/** «Свой список» без единой сети означал бы «весь трафик». */
	const ready = $derived(
		!request.busy && fields.name !== '' && (!peer || address.trim() !== '') && (routes !== 'own' || fields.allowedIps.length > 0),
	);
	const addressHint = $derived.by(() => {
		if (peer) return undefined;
		if (!address.trim()) return m.m_awgserver_address_auto();
		return typed ? undefined : m.m_awgserver_address_picked();
	});

	/** Поле «Свой список» есть только у своего пункта. */
	const shown = $derived(['name', 'address', 'dns', 'remoteSubnets', ...(routes === 'own' ? ['allowedIps'] : [])]);
	const at = (field: string) => errorAt(request.error, field);
	/** К занятой сети — подсказка, что делать. */
	const netsError = $derived(
		request.error instanceof ApiError && request.error.code === 'awgserver.subnet_occupied'
			? `${at('remoteSubnets')}. ${m.m_awgserver_nets_differ()}`
			: at('remoteSubnets'),
	);
	const failed = $derived(elsewhere(request.error, shown) ? failureText(m.m_awgserver_save_failed(), request.error) : undefined);

	/** Только изменённое: присланные сети модуль заново сверяет с роутером. */
	function patch(next: typeof fields): PeerPatch {
		const before = {
			name: start.name,
			address: start.address || undefined,
			dns: entries(start.dns),
			allowedIps: entries(start.allowed),
			remoteSubnets: entries(start.nets),
		};
		const changed = Object.entries(next).filter(
			([key, value]) => value !== undefined && JSON.stringify(value) !== JSON.stringify(before[key as keyof typeof before]),
		);
		if (sameNets(next.allowedIps, before.allowedIps)) return Object.fromEntries(changed.filter(([key]) => key !== 'allowedIps'));
		return Object.fromEntries(changed);
	}

	async function signature(): Promise<PeerSignature> {
		const { generateSignature } = await import('$lib/signature');
		return { profile: 'quic_initial', ...generateSignature('quic_initial').packets };
	}

	async function save() {
		const done = await request.run(async () => {
			const next = { ...fields };
			if (isPreset(routes)) next.allowedIps = presetList(routes, await getPeerOptions(server, next.dns));
			if (peer) await editPeer(server, peer.id, patch(next));
			else await addPeer(server, { ...next, signature: wireguard ? undefined : await signature() });
		});
		if (!done) return;
		onsaved();
		onclose();
	}
</script>

<EditDrawer
	title={peer ? m.m_awgserver_edit_client() : m.m_awgserver_new_client()}
	doneLabel={peer ? m.common_save() : m.common_add()}
	{ready}
	{touched}
	ondone={save}
	{onclose}
>
	<!-- Правка поля снимает отказ: он был о прежнем значении. -->
	<div class="fields" oninput={() => (request.error = null)}>
	<Input label={m.m_awgserver_name()} bind:value={name} error={at('name')} autofocus={!peer} fullWidth />
	<Input label={m.m_awgserver_address()} hint={addressHint} error={at('address')} bind:value={address} oninput={() => (typed = true)} spellcheck={false} fullWidth />
	<Dropdown
		label={m.m_awgserver_routes()}
		value={routes}
		options={routeOptions}
		onchange={(next) => {
			routes = next;
			picked = true;
		}}
		fullWidth
	/>
	{#if routes === 'own'}
		<Input label={m.m_awgserver_routes_list()} rows={3} bind:value={allowed} error={at('allowedIps')} spellcheck={false} fullWidth />
	{/if}
	<Input label={m.m_awgserver_dns()} hint={m.m_awgserver_dns_hint()} error={at('dns')} bind:value={dns} spellcheck={false} fullWidth />
	<Input
		label={m.m_awgserver_nets_field()}
		hint={m.m_awgserver_nets_hint()}
		error={netsError}
		rows={2}
		bind:value={nets}
		spellcheck={false}
		fullWidth
	/>
	{#if failed}
		<Plate tone="error" role="alert">{failed}</Plate>
	{/if}
	</div>
</EditDrawer>

<style>
	.fields {
		display: contents;
	}
</style>
