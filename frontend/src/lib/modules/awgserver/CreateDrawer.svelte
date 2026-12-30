<!-- Новый сервер. Подсказки берутся один раз при открытии: ввод они не затирают. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import { Dropdown, Input, SegmentedControl } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { isIPv4 } from '$lib/utils/cidr';
	import { failureText, notifyActionFailure, reasonText } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';
	import { getOptions } from './api';
	import { parseNet } from './changes';
	import { create, homeSegment, hostOf, type Access } from './create';
	import { elsewhere, errorAt } from './fields';
	import ServerField from './ServerField.svelte';
	import type { ServerMode, ServerOptions } from './types';

	let { onclose }: { onclose: () => void } = $props();

	let name = $state('');
	let mode = $state<ServerMode>('3.1');
	let net = $state('');
	let port = $state('');
	let access = $state<Access>('both');
	let endpoint = $state('');
	/** Найденный адрес не присылается: иначе он бы застыл в записи. */
	let typedHost = $state(false);
	let typedNet = $state(false);
	let typedPort = $state(false);
	let options = $state.raw<ServerOptions>();
	let refused = $state('');
	const request = new Request();

	onMount(async () => {
		try {
			options = await getOptions();
		} catch (e) {
			refused = reasonText(e);
			return;
		}
		if (!typedNet) net = options.subnet ? hostOf(options.subnet) : '';
		if (!typedPort) port = String(options.port ?? '');
		if (!typedHost) endpoint = options.endpointHost ?? '';
	});

	const home = $derived(homeSegment(options));
	const parsed = $derived(parseNet(net));
	const portNumber = $derived(Number(port));
	const ready = $derived(
		!request.busy && (!!options || !!refused) && name.trim() !== '' && !!parsed && Number.isInteger(portNumber) && portNumber > 0 && portNumber < 65536,
	);
	const touched = $derived(!!name || typedNet || typedPort || typedHost || mode !== '3.1' || access !== 'both');

	const shown = ['name', 'mode', 'address', 'prefix', 'port', 'endpointHost'];
	const failed = $derived(elsewhere(request.error, shown) ? failureText(m.m_awgserver_create_failed(), request.error) : undefined);

	const accessOptions = $derived([
		{ value: 'both' as Access, label: m.m_awgserver_create_access_both(), disabled: !home },
		{ value: 'internet' as Access, label: m.m_awgserver_create_access_internet() },
		{ value: 'home' as Access, label: m.m_awgserver_create_access_home(), disabled: !home },
	]);
	/** Сегментов нет — домашнюю сеть не открыть. */
	const chosen = $derived(home ? access : 'internet');

	const endpointHint = $derived.by(() => {
		if (typedHost) return m.m_awgserver_create_endpoint_own();
		const found = options?.endpointHost;
		if (!found) return options ? m.m_awgserver_create_endpoint_none() : undefined;
		return isIPv4(found) || found.includes(':') ? m.m_awgserver_create_endpoint_ip() : m.m_awgserver_create_endpoint_keendns();
	});

	async function save() {
		let made: Awaited<ReturnType<typeof create>> | undefined;
		await request.run(async () => {
			const host = endpoint.trim();
			made = await create(
				{ name: name.trim(), mode, ...parsed!, port: portNumber, ...(typedHost && host && { endpointHost: host }) },
				chosen,
				home,
			);
		});
		if (!made) return;
		if (made.failed) notifyActionFailure(m.m_awgserver_create_access_failed(), made.failed);
		else notifications.success(m.m_awgserver_created());
		await goto(`/servers/wireguard/${encodeURIComponent(made.id)}`);
	}
</script>

<EditDrawer title={m.m_awgserver_new_server()} doneLabel={m.m_awgserver_create()} {ready} {touched} ondone={save} {onclose}>
	<Input label={m.m_awgserver_name()} bind:value={name} error={errorAt(request.error, 'name')} oninput={() => (request.error = null)} autofocus fullWidth />
	<div class="mode">
		<span>{m.m_awgserver_create_version()}</span>
		<SegmentedControl
			value={mode}
			options={[
				{ value: '3.1', label: '3.1' },
				{ value: '2.0', label: '2.0' },
			]}
			ariaLabel={m.m_awgserver_create_version()}
			onchange={(next) => {
				mode = next;
				request.error = null;
			}}
		/>
		{#if errorAt(request.error, 'mode')}<p class="error" role="alert">{errorAt(request.error, 'mode')}</p>{/if}
		<p>{m.m_awgserver_create_version_hint()}</p>
	</div>
	<div class="pair">
		<ServerField
			field="net"
			label={m.m_awgserver_net_line()}
			bind:value={net}
			hint={typedNet || !options ? m.m_awgserver_net_hint() : options.subnet ? m.m_awgserver_create_net_picked() : m.m_awgserver_create_no_net()}
			error={errorAt(request.error, 'address', 'prefix') ?? (net.trim() && !parsed ? m.m_awgserver_net_invalid() : undefined)}
			oninput={() => {
				typedNet = true;
				request.error = null;
			}}
		/>
		<ServerField
			field="port"
			bind:value={port}
			hint={typedPort || !options?.port ? undefined : m.m_awgserver_create_port_picked()}
			error={errorAt(request.error, 'port')}
			oninput={() => {
				typedPort = true;
				request.error = null;
			}}
		/>
	</div>
	<Dropdown
		label={m.m_awgserver_create_access()}
		value={chosen}
		options={accessOptions}
		hint={m.m_awgserver_create_access_hint()}
		onchange={(next) => (access = next)}
		fullWidth
	/>
	<ServerField
		field="endpoint"
		label={m.m_awgserver_endpoint()}
		bind:value={endpoint}
		hint={endpointHint}
		error={errorAt(request.error, 'endpointHost')}
		oninput={() => {
			typedHost = true;
			request.error = null;
		}}
	/>
	{#if refused}<Plate tone="warn">{m.m_awgserver_options_failed({ reason: refused })}</Plate>{/if}
	{#if failed}<Plate tone="error" role="alert">{failed}</Plate>{/if}
</EditDrawer>

<style>
	.mode {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 6px;
		font-size: 12px;
		color: var(--color-text-secondary);
	}

	.mode p {
		margin: 0;
	}

	.mode .error {
		color: var(--color-error);
	}

	.pair {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 12px;
		align-items: start;
	}

	@media (max-width: 480px) {
		.pair {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
