<!-- Окно клиента: новый или правка. Поля берутся один раз при открытии — перечитывание под окном ввод не трогает. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import { Dropdown, Input } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { ApiError } from '$lib/api/core';
	import { m } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';
	import { addPeer, editPeer } from './api';
	import type { PeerPatch, PeerSignature, PeerView } from './types';

	interface Props {
		server: string;
		/** Нет — новый клиент. */
		peer?: PeerView;
		onclose: () => void;
		onsaved: () => void;
	}

	let { server, peer, onclose, onsaved }: Props = $props();

	const lines = (list: string[]) => list.join('\n');
	const entries = (text: string) => text.split(/[\s,;]+/).filter(Boolean);

	const start = untrack(() => ({
		name: peer?.name ?? '',
		address: peer?.address ?? '',
		dns: lines(peer?.dns ?? []),
		routes: peer?.allowedIps.length ? 'own' : 'all',
		allowed: lines(peer?.allowedIps ?? []),
		nets: lines(peer?.remoteSubnets ?? []),
	}));
	let name = $state(start.name);
	let address = $state(start.address);
	let dns = $state(start.dns);
	let routes = $state(start.routes);
	let allowed = $state(start.allowed);
	let nets = $state(start.nets);
	const request = new Request();

	const fields = $derived({
		name: name.trim(),
		address: address.trim() || undefined,
		dns: entries(dns),
		allowedIps: routes === 'own' ? entries(allowed) : [],
		remoteSubnets: entries(nets),
	});
	const touched = $derived(
		name !== start.name || address !== start.address || dns !== start.dns || nets !== start.nets || routes !== start.routes || allowed !== start.allowed,
	);
	/** «Свой список» без единой сети означал бы «весь трафик». */
	const ready = $derived(!request.busy && fields.name !== '' && (routes === 'all' || fields.allowedIps.length > 0));

	/** Отказ о занятой сети — под полем сетей, прочие — под окном. */
	const occupied = $derived(request.error instanceof ApiError && request.error.code === 'awgserver.subnet_occupied' ? request.error.message : undefined);
	const failed = $derived(request.error && !occupied ? failureText(m.m_awgserver_save_failed(), request.error) : undefined);

	/** Только изменённое: присланные сети модуль заново сверяет с роутером. */
	function patch(): PeerPatch {
		const before = {
			name: start.name,
			address: start.address || undefined,
			dns: entries(start.dns),
			allowedIps: entries(start.allowed),
			remoteSubnets: entries(start.nets),
		};
		return Object.fromEntries(
			Object.entries(fields).filter(([key, value]) => value !== undefined && JSON.stringify(value) !== JSON.stringify(before[key as keyof typeof before])),
		);
	}

	async function signature(): Promise<PeerSignature> {
		const { generateSignature } = await import('$lib/signature');
		return { profile: 'quic_initial', ...generateSignature('quic_initial').packets };
	}

	async function save() {
		const done = await request.run(async () => {
			if (peer) await editPeer(server, peer.id, patch());
			else await addPeer(server, { ...fields, signature: await signature() });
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
	<Input label={m.m_awgserver_name()} bind:value={name} autofocus={!peer} fullWidth />
	<Input label={m.m_awgserver_address()} hint={peer ? undefined : m.m_awgserver_address_auto()} bind:value={address} spellcheck={false} fullWidth />
	<Dropdown
		label={m.m_awgserver_routes()}
		bind:value={routes}
		options={[
			{ value: 'all', label: m.m_awgserver_routes_all() },
			{ value: 'own', label: m.m_awgserver_routes_own() },
		]}
		fullWidth
	/>
	{#if routes === 'own'}
		<Input label={m.m_awgserver_routes_list()} rows={3} bind:value={allowed} spellcheck={false} fullWidth />
	{/if}
	<Input label={m.m_awgserver_dns()} hint={m.m_awgserver_dns_hint()} bind:value={dns} spellcheck={false} fullWidth />
	<Input
		label={m.m_awgserver_nets_field()}
		hint={m.m_awgserver_nets_hint()}
		error={occupied}
		rows={2}
		bind:value={nets}
		oninput={() => (request.error = null)}
		spellcheck={false}
		fullWidth
	/>
	{#if failed}
		<Plate tone="error" role="alert">{failed}</Plate>
	{/if}
</EditDrawer>
