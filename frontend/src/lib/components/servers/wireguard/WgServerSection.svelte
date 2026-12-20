<script lang="ts">
	// Раздел сервера WireGuard в виде роутера: заголовок с переключателем и
	// плашкой состояния, строки «подпись — значение», ссылки-действия,
	// таблица «Клиенты» и окна клиента, конфигурации и обфускации.
	import { m } from '$lib/i18n';
	import type {
		ASCParams,
		ManagedServer,
		ManagedServerStats,
		WireguardServer,
		WireguardServerConfig,
		WireguardServerPeerConfig,
	} from '$lib/types';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { servers } from '$lib/stores/servers';
	import { Badge, ConfirmModal, Toggle, VersionBadge } from '$lib/components/ui';
	import { classifyAwgVersionFromAsc } from '$lib/utils/classifyAwgVersion';
	import { formatHostPort, resolveClientEndpointHost } from '$lib/utils/endpoint';
	import { maskToPrefix, resolveNatMode } from '$lib/utils/network';
	import { patchSystemServerEnabledInSnapshot, systemServerIsUp } from '$lib/utils/systemServerState';
	import ConfGeneratorModal from '../ConfGeneratorModal.svelte';
	import PeerConfModal from '../PeerConfModal.svelte';
	import { isMarkedSystemServer } from '../systemServers';
	import WgClientsTable from './WgClientsTable.svelte';
	import WgObfuscationEditor from './WgObfuscationEditor.svelte';
	import WgPeerEditor from './WgPeerEditor.svelte';

	interface Common {
		/** WAN IP роутера — запрашивается страницей один раз. */
		wanIP: string;
		/** Запрос WAN IP не удался. */
		wanFailed: boolean;
		/** Сегменты LAN: имя → подпись. */
		lanSegmentOptions: { value: string; label: string }[];
		routerIP: string;
		onconfigure: () => void;
	}
	type Props = Common &
		(
			| { kind: 'managed'; server: ManagedServer; stats: ManagedServerStats | null }
			| { kind: 'system'; server: WireguardServer; onunmark?: (id: string) => void }
		);

	const props: Props = $props();

	const managed = $derived(props.kind === 'managed' ? props.server : null);
	const system = $derived(props.kind === 'system' ? props.server : null);
	const stats = $derived(props.kind === 'managed' ? props.stats : null);
	const isMarked = $derived(system ? isMarkedSystemServer(system) : false);
	const onunmark = $derived(props.kind === 'system' ? props.onunmark : undefined);

	const name = $derived(
		managed ? managed.description || managed.interfaceName : system ? system.description || system.id : '',
	);
	const address = $derived(props.server.address);
	const port = $derived(props.server.listenPort);

	// Managed: статистика не пришла — состояние неизвестно, переключать нельзя.
	const statusUnknown = $derived(props.kind === 'managed' && stats === null);
	const isUp = $derived(system ? systemServerIsUp(system) : stats?.status === 'up');
	const badge = $derived<{ state: 'ok' | 'off' | 'warn'; text: string }>(
		statusUnknown
			? { state: 'warn', text: m.servers_wg_state_unknown() }
			: isUp
				? { state: 'ok', text: m.servers_wg_state_running() }
				: { state: 'off', text: m.servers_wg_state_off() },
	);

	const keenDns = $derived(system?.keenDnsDomain ?? '');
	const clientHost = $derived(
		managed
			? (managed.endpoint || props.wanIP).trim()
			: resolveClientEndpointHost(system?.endpoint ?? '', keenDns, props.wanIP),
	);

	const egress = $derived.by(() => {
		if (system) {
			if (system.natModeKnown === false) return m.servers_wg_egress_unknown();
			return resolveNatMode(system.natMode, system.natEnabled) === 'none'
				? m.servers_wg_egress_none()
				: m.servers_wg_egress_nat_on();
		}
		if (!managed) return '';
		const mode = resolveNatMode(managed.natMode, managed.natEnabled);
		const nat =
			mode === 'full'
				? m.servers_wg_egress_full()
				: mode === 'internet-only'
					? m.servers_wg_egress_internet()
					: m.servers_wg_egress_none();
		const segs = (managed.lanSegments ?? []).map(
			(name) => props.lanSegmentOptions.find((o) => o.value === name)?.label || name,
		);
		return segs.length ? `${nat} · ${m.servers_wg_egress_segments({ list: segs.join(', ') })}` : nat;
	});

	const policy = $derived.by(() => {
		if (system?.policyKnown === false) return m.servers_wg_policy_unknown();
		const p = props.server.policy || 'none';
		return p === 'none' ? m.servers_policy_default() : p;
	});

	// Сводка обфускации — только у managed.
	// Ключ — имя интерфейса (строка): каждое событие servers приносит новый
	// объект сервера, а чтение ASC — запрос к NDMS.
	let asc = $state<ASCParams | null>(null);
	const ascId = $derived(managed?.interfaceName ?? null);
	// Окно обфускации записало параметры — сводку перечитать.
	let ascRev = $state(0);
	$effect(() => {
		const id = ascId;
		void ascRev;
		if (!id) return;
		let cancelled = false;
		api.getManagedServerASC(id)
			.then((p) => !cancelled && (asc = p))
			.catch(() => !cancelled && (asc = null));
		return () => {
			cancelled = true;
		};
	});
	const awgVersion = $derived(classifyAwgVersionFromAsc(asc));

	let toggling = $state(false);
	let restarting = $state(false);
	let confirmDelete = $state(false);
	let deleting = $state(false);

	async function toggleEnabled(enabled: boolean) {
		toggling = true;
		try {
			if (managed) {
				servers.applyMutationResponse(await api.setManagedServerEnabled(managed.interfaceName, enabled));
			} else if (system) {
				const fresh = await api.setWireguardServerEnabled(system.id, enabled);
				servers.applyMutationResponse(patchSystemServerEnabledInSnapshot(fresh, system.id, enabled));
			}
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.servers_card_toggle_failed());
		} finally {
			toggling = false;
		}
	}

	async function restartOrStart() {
		if (restarting) return;
		restarting = true;
		try {
			if (managed) await api.restartManagedServer(managed.interfaceName);
			else if (system) await api.restartWireguardServer(system.id);
			notifications.success(isUp ? m.servers_card_restart_sent() : m.servers_card_start_sent());
			servers.invalidate();
		} catch {
			notifications.warning(m.servers_card_cmd_maybe_sent());
		} finally {
			restarting = false;
		}
	}

	async function remove() {
		if (!managed) return;
		deleting = true;
		try {
			servers.applyMutationResponse(await api.deleteManagedServer(managed.interfaceName));
			notifications.success(m.servers_managed_deleted());
			confirmDelete = false;
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.servers_card_delete_failed());
		} finally {
			deleting = false;
		}
	}

	let ascOpen = $state(false);
	// Окно клиента: publicKey null — новый клиент.
	let peerEditing = $state<{ publicKey: string | null } | null>(null);
	let conf = $state<{ publicKey: string; name: string } | null>(null);
	const serverId = $derived(managed ? managed.interfaceName : (system?.id ?? ''));

	function openConf(publicKey: string) {
		if (system) {
			const p = system.peers?.find((x) => x.publicKey === publicKey);
			// Клиент, созданный через AWG Manager, имеет сохранённые ключи — готовый
			// .conf; ключей нет (клиент из веб-интерфейса Keenetic) — генератор по
			// вручную введённому приватному ключу.
			if (!p?.confAvailable) {
				void openConfGen(publicKey);
				return;
			}
			conf = { publicKey, name: p.description || 'peer' };
			return;
		}
		const p = managed?.peers?.find((x) => x.publicKey === publicKey);
		conf = { publicKey, name: p?.description || 'peer' };
	}

	// «Конфигурация по ключу»: .conf для клиента, чьих ключей у нас нет.
	let gen = $state<{
		config: WireguardServerConfig;
		asc: ASCParams | null;
		peer: WireguardServerPeerConfig;
		choose: boolean;
	} | null>(null);

	async function openConfGen(publicKey?: string) {
		if (!system) return;
		try {
			const [config, ascParams] = await Promise.all([
				api.getServerConfig(system.id),
				api.getASCParams(system.id).catch(() => null),
			]);
			const peer = config.peers.find((p) => p.publicKey === publicKey) ?? config.peers[0];
			if (!peer) {
				notifications.warning(m.servers_card_no_peers());
				return;
			}
			gen = { config, asc: ascParams, peer, choose: !publicKey };
		} catch {
			notifications.error(m.servers_card_conf_load_failed());
		}
	}
</script>

<section class="kv-section wg-server">
	<h2 class="kv-title wg-head">
		<Toggle
			checked={isUp}
			controlled
			onchange={toggleEnabled}
			disabled={toggling || restarting || deleting || statusUnknown}
			loading={toggling}
			ariaLabel={m.servers_wg_toggle_aria({ name })}
			size="sm"
			spinner="none"
		/>
		<span class="wg-name">{name}</span>
		{#if system}<span class="kv-muted wg-mark">{m.servers_wg_system_mark()}</span>{/if}
		<Badge state={badge.state}>{badge.text}</Badge>
	</h2>

	<div class="kv-row">
		<span class="kv-label">{m.servers_wg_row_address()}</span>
		<span class="kv-value kv-mono">{address}/{maskToPrefix(props.server.mask)} · {m.servers_wg_port({ port })}</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.servers_wg_row_endpoint()}</span>
		<span class="kv-value kv-mono">
			{#if !clientHost}
				—{#if props.wanFailed}<span class="kv-muted">{m.servers_wg_wan_failed_short()}</span>{/if}
			{:else if keenDns && clientHost === keenDns}
				<a href="https://{keenDns}" target="_blank" rel="noopener noreferrer">{formatHostPort(clientHost, port)}</a>
			{:else}
				{formatHostPort(clientHost, port)}
			{/if}
		</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.servers_wg_row_egress()}</span>
		<span class="kv-value">{egress}</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.servers_policy_title()}</span>
		<span class="kv-value">{policy}</span>
	</div>
	{#if managed}
		<div class="kv-row">
			<span class="kv-label">{m.tunnel_detail_tab_obfuscation()}</span>
			<span class="kv-value">
				{#if asc}
					<VersionBadge kind="awg" value={awgVersion} />
					<span class="kv-mono">{awgVersion === 'wg' ? m.servers_wg_obf_none() : `Jc ${asc.jc}`}</span>
				{:else}
					—
				{/if}
			</span>
		</div>
	{/if}

	{#if managed?.foreignAcls?.length}
		<p class="field-callout-warn">{m.servers_managed_foreign_acls({ acls: managed.foreignAcls.join(', ') })}</p>
	{/if}

	<div class="kv-links">
		<button type="button" class="kv-link" onclick={props.onconfigure}>{m.servers_wg_configure()}</button>
		{#if managed}
			<button type="button" class="kv-link" onclick={() => (ascOpen = true)}>
				{m.tunnel_detail_tab_obfuscation()}
			</button>
		{/if}
		<button type="button" class="kv-link" disabled={restarting || toggling || deleting} onclick={restartOrStart}>
			{statusUnknown || isUp ? m.common_restart() : m.common_start()}
		</button>
		{#if managed}
			<button type="button" class="kv-link kv-link-danger" disabled={deleting} onclick={() => (confirmDelete = true)}>
				{m.common_delete()}
			</button>
		{:else if system}
			<button type="button" class="kv-link" disabled={!system.peers?.length} onclick={() => openConfGen()}>
				{m.servers_wg_conf_by_key()}
			</button>
			{#if isMarked && onunmark}
				<button type="button" class="kv-link" onclick={() => onunmark(system.id)}>
					{m.servers_wg_unmark()}
				</button>
			{/if}
		{/if}
	</div>

	{#if managed}
		<WgClientsTable
			kind="managed"
			serverId={managed.interfaceName}
			peers={managed.peers ?? []}
			stats={stats?.peers ?? []}
			onadd={() => (peerEditing = { publicKey: null })}
			onedit={(publicKey) => (peerEditing = { publicKey })}
			onconf={openConf}
		/>
	{:else if system}
		<WgClientsTable
			kind="system"
			serverId={system.id}
			peers={system.peers ?? []}
			onadd={() => (peerEditing = { publicKey: null })}
			onedit={(publicKey) => (peerEditing = { publicKey })}
			onconf={openConf}
		/>
	{/if}
</section>

{#if peerEditing}
	{@const key = peerEditing.publicKey}
	{#if managed}
		<WgPeerEditor
			kind="managed"
			server={managed}
			peer={key === null ? null : (managed.peers?.find((p) => p.publicKey === key) ?? null)}
			routerIP={props.routerIP}
			onclose={() => (peerEditing = null)}
		/>
	{:else if system}
		<WgPeerEditor
			kind="system"
			server={system}
			peer={key === null ? null : (system.peers?.find((p) => p.publicKey === key) ?? null)}
			routerIP={props.routerIP}
			onclose={() => (peerEditing = null)}
		/>
	{/if}
{/if}

{#if conf}
	<PeerConfModal
		open
		{serverId}
		pubkey={conf.publicKey}
		peerName={conf.name}
		kind={props.kind}
		onclose={() => (conf = null)}
	/>
{/if}

{#if ascOpen && managed}
	<WgObfuscationEditor
		serverId={managed.interfaceName}
		{name}
		peerCount={managed.peers?.length ?? 0}
		onclose={() => (ascOpen = false)}
		onsaved={() => ascRev++}
	/>
{/if}

<ConfirmModal
	open={confirmDelete}
	title={m.servers_wg_delete_title({ name })}
	message={m.servers_wg_delete_message()}
	confirmLabel={m.common_delete()}
	variant="danger"
	busy={deleting}
	onConfirm={remove}
	onClose={() => (confirmDelete = false)}
/>

{#if gen}
	<ConfGeneratorModal
		open
		serverConfig={gen.config}
		peer={gen.peer}
		peers={gen.choose ? gen.config.peers : undefined}
		ascParams={gen.asc}
		endpointHost={clientHost}
		routerIP={props.routerIP}
		onclose={() => (gen = null)}
	/>
{/if}

<style>
	.wg-head {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 10px;
		margin-bottom: 8px;
	}
	.wg-name {
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.wg-mark {
		font-weight: 400;
	}
</style>
