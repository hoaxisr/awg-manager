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
	import { notifyActionFailure, notifyDeleteFailure, notifyToggleFailure } from '$lib/utils/failure';
	import { servers } from '$lib/stores/servers';
	import { Badge, ConfirmModal, Toggle } from '$lib/components/ui';
	import { bracketIPv6Host, resolveClientEndpointHost } from '$lib/utils/endpoint';
	import { patchManagedServerEnabledInSnapshot, patchSystemServerEnabledInSnapshot, systemServerIsUp } from '$lib/utils/systemServerState';
	import ConfGeneratorModal from '../ConfGeneratorModal.svelte';
	import PeerConfModal from '../PeerConfModal.svelte';
	import { isMarkedSystemServer } from '../systemServers';
	import WgClientsTable from './WgClientsTable.svelte';
	import WgObfuscationEditor from './WgObfuscationEditor.svelte';
	import WgServerRows from './WgServerRows.svelte';
	import WgPeerEditor from './WgPeerEditor.svelte';

	interface Common {
		/** WAN IP роутера — запрашивается страницей один раз. */
		wanIP: string;
		/** Запрос WAN IP не удался. */
		wanFailed: boolean;
		/** Имя KeenDNS при прямом доступе: сервер без своего адреса отдаёт клиентам его. */
		keenDns: string;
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

	const clientHost = $derived(
		bracketIPv6Host(resolveClientEndpointHost(props.server.endpoint ?? '', props.keenDns, props.wanIP)),
	);

	// Окно обфускации записало параметры — сводку строк перечитать.
	let ascRev = $state(0);

	let toggling = $state(false);
	let restarting = $state(false);
	let confirmDelete = $state(false);
	let deleting = $state(false);

	async function toggleEnabled(enabled: boolean) {
		toggling = true;
		try {
			if (managed) {
				const id = managed.interfaceName;
				const fresh = await api.setManagedServerEnabled(id, enabled);
				servers.applyMutationResponse(patchManagedServerEnabledInSnapshot(fresh, id, enabled));
			} else if (system) {
				const fresh = await api.setWireguardServerEnabled(system.id, enabled);
				servers.applyMutationResponse(patchSystemServerEnabledInSnapshot(fresh, system.id, enabled));
			}
		} catch (e) {
			notifyToggleFailure(name, enabled, e);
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
			notifyDeleteFailure(name, e);
		} finally {
			deleting = false;
		}
	}

	let ascOpen = $state(false);
	// Окно клиента: publicKey null — новый клиент.
	let peerEditing = $state<{ publicKey: string | null } | null>(null);
	let conf = $state<{ publicKey: string; name: string; qr?: boolean } | null>(null);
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

	// Новому клиенту сразу нужны его настройки: телефону — QR-код.
	function openCreatedConf(publicKey: string, name: string) {
		conf = { publicKey, name: name || 'peer', qr: true };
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
		} catch (e) {
			notifyActionFailure(m.servers_card_conf_load_failed(), e);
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

	{#if managed}
		<WgServerRows kind="managed" server={managed} {clientHost} keenDns={props.keenDns} wanFailed={props.wanFailed} lanSegmentOptions={props.lanSegmentOptions} {ascRev} />
	{:else if system}
		<WgServerRows kind="system" server={system} {clientHost} keenDns={props.keenDns} wanFailed={props.wanFailed} lanSegmentOptions={props.lanSegmentOptions} {ascRev} />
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
			stats={stats?.peers ?? null}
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
			oncreated={openCreatedConf}
		/>
	{:else if system}
		<WgPeerEditor
			kind="system"
			server={system}
			peer={key === null ? null : (system.peers?.find((p) => p.publicKey === key) ?? null)}
			routerIP={props.routerIP}
			onclose={() => (peerEditing = null)}
			oncreated={openCreatedConf}
		/>
	{/if}
{/if}

{#if conf}
	<PeerConfModal
		open
		{serverId}
		pubkey={conf.publicKey}
		peerName={conf.name}
		qrFirst={conf.qr}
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
