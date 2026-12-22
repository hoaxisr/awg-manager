<script lang="ts">
	// Окно клиента сервера WireGuard: создание и правка, наш и системный сервер.
	// Черновик и сохранённое берутся один раз при открытии: обновления списка
	// (SSE) не трогают поля и не решают, что «изменено».
	import { untrack } from 'svelte';
	import { m, uiText, type UiText } from '$lib/i18n';
	import type { ManagedPeer, ManagedServer, WireguardServer, WireguardServerPeer } from '$lib/types';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { servers } from '$lib/stores/servers';
	import { Button, EditorShell, Input, Toggle } from '$lib/components/ui';
	import {
		protocols,
		calcTotalChars,
		MAX_SIGNATURE_CHARS,
		type ProtocolKey,
		type SignaturePackets,
	} from '$lib/utils/protocols';
	import {
		validateTunnelIP,
		validateDNSList,
		validatePeerNetworks,
		parseRemoteSubnets,
		normalizeClientAllowedIPs,
		formatClientAllowedIPs,
	} from '$lib/utils/peerForm';
	import { hostIP, suggestNextPeerIP, systemPeerTunnelIP } from '$lib/utils/serverPeerOptions';
	import PeerNetworksFields from '../PeerNetworksFields.svelte';
	import PeerSignatureEditor from '../PeerSignatureEditor.svelte';
	import { routerDnsHint } from '../routerDnsHint';

	interface Common {
		/** LAN-адрес роутера для «DNS роутера»; пусто — переключателя нет. */
		routerIP?: string;
		onclose: () => void;
		/** Новый клиент заведён: владелец показывает его конфигурацию. */
		oncreated?: (publicKey: string, name: string) => void;
	}
	/** peer null — новый клиент. */
	type Props = Common &
		(
			| { kind: 'managed'; server: ManagedServer; peer: ManagedPeer | null }
			| { kind: 'system'; server: WireguardServer; peer: WireguardServerPeer | null }
		);

	const props: Props = $props();
	const routerIP = $derived(props.routerIP ?? '');

	interface Draft {
		description: string;
		tunnelIP: string;
		dns: string;
		useRouterDNS: boolean;
		clientAllowedIPs: string;
		remoteSubnets: string;
		sigProfile: ProtocolKey | '';
		sigPackets: SignaturePackets;
	}

	// Всё, что зависит от клиента и сервера, — с момента открытия.
	const opened = untrack(() => {
		const { kind, server, peer } = props;
		const serverId = kind === 'managed' ? server.interfaceName : server.id;
		const usedIPs =
			kind === 'managed'
				? (server.peers ?? []).map((p) => hostIP(p.tunnelIP))
				: (server.peers ?? []).map((p) => hostIP(systemPeerTunnelIP(p)));
		const dns = peer?.dns ?? '';
		const profile = peer?.signatureProfile ?? '';
		const draft: Draft = {
			description: peer?.description ?? '',
			tunnelIP: peer
				? kind === 'managed'
					? (peer as ManagedPeer).tunnelIP
					: systemPeerTunnelIP(peer)
				: suggestNextPeerIP(server.address, usedIPs),
			dns,
			useRouterDNS: !!peer && !!props.routerIP && dns === props.routerIP,
			clientAllowedIPs: formatClientAllowedIPs(peer?.clientAllowedIPs ?? ''),
			remoteSubnets: (peer?.remoteSubnets ?? []).join('\n'),
			sigProfile: profile in protocols ? (profile as ProtocolKey) : '',
			sigPackets: {
				i1: peer?.i1 ?? '',
				i2: peer?.i2 ?? '',
				i3: peer?.i3 ?? '',
				i4: peer?.i4 ?? '',
				i5: peer?.i5 ?? '',
			},
		};
		return {
			kind,
			serverId,
			publicKey: peer?.publicKey ?? null,
			// Сигнатуре и сетям негде жить без локального ключа клиента: пир
			// заведён вне AWG Manager, бэкенд такую правку отвергает (NO_PEER_SECRET).
			hasRecord: kind === 'managed' || !peer || (peer as WireguardServerPeer).confAvailable === true,
			draft,
		};
	});

	const creating = opened.publicKey === null;
	const baseline = opened.draft;
	let draft = $state<Draft>({ ...baseline, sigPackets: { ...baseline.sigPackets } });

	const sigShown = !creating && opened.hasRecord;
	const sigDirty = $derived(
		draft.sigProfile !== baseline.sigProfile ||
			(['i1', 'i2', 'i3', 'i4', 'i5'] as const).some((k) => draft.sigPackets[k] !== baseline.sigPackets[k]),
	);
	const dirty = $derived(
		sigDirty ||
			(['description', 'tunnelIP', 'dns', 'useRouterDNS', 'clientAllowedIPs', 'remoteSubnets'] as const).some(
				(k) => draft[k] !== baseline[k],
			),
	);

	// У чужого пира системного сервера адреса может не быть, а сохранить имя ему
	// всё равно надо: нетронутый адрес системного клиента не проверяется.
	const ipError = $derived(
		opened.kind === 'managed' || creating || draft.tunnelIP !== baseline.tunnelIP
			? validateTunnelIP(draft.tunnelIP)
			: null,
	);
	const dnsError = $derived(validateDNSList(draft.dns));
	const netError = $derived(validatePeerNetworks(draft.clientAllowedIPs, draft.remoteSubnets));
	const sigOver = $derived(sigShown && calcTotalChars(draft.sigPackets) > MAX_SIGNATURE_CHARS);

	let busy = $state(false);
	let saveError = $state<UiText>('');
	// Правка полей снимает сообщение прошлой попытки.
	$effect(() => {
		JSON.stringify(draft);
		untrack(() => (saveError = ''));
	});

	function loadPresets() {
		return opened.kind === 'managed'
			? api.getManagedPeerPresets(opened.serverId, draft.dns)
			: api.getSystemServerPeerPresets(opened.serverId, draft.dns);
	}

	async function save(): Promise<void> {
		if (busy) return;
		busy = true;
		saveError = '';
		const d = $state.snapshot(draft) as Draft;
		const { serverId, publicKey } = opened;
		const nets = {
			clientAllowedIPs: normalizeClientAllowedIPs(d.clientAllowedIPs),
			remoteSubnets: parseRemoteSubnets(d.remoteSubnets),
		};
		const signature = sigDirty ? { profile: d.sigProfile, ...d.sigPackets } : undefined;
		let created: string | undefined;
		try {
			if (opened.kind === 'managed') {
				if (publicKey === null) {
					// Ответ — сам клиент; список обновит событие servers.
					created = (
						await api.addManagedPeer(serverId, { description: d.description, tunnelIP: d.tunnelIP, dns: d.dns || undefined, ...nets })
					).publicKey;
				} else {
					servers.applyMutationResponse(
						await api.updateManagedPeer(serverId, publicKey, {
							description: d.description,
							tunnelIP: d.tunnelIP,
							dns: d.dns || undefined,
							...nets,
							signature,
						}),
					);
				}
			} else {
				const fresh =
					publicKey === null
						? await api.addSystemServerPeer(serverId, { description: d.description, tunnelIP: d.tunnelIP, dns: d.dns, ...nets })
						: await api.updateSystemServerPeer(serverId, publicKey, {
								description: d.description,
								tunnelIP: d.tunnelIP,
								dns: d.dns,
								...nets,
								signature,
							});
				servers.applyMutationResponse(fresh);
				if (publicKey === null) {
					// Ответ — весь список: новый клиент узнаётся по своему адресу.
					created = fresh.servers
						.find((s) => s.id === serverId)
						?.peers?.find((p) => p.confAvailable && hostIP(systemPeerTunnelIP(p)) === hostIP(d.tunnelIP))?.publicKey;
				}
				servers.invalidate();
			}
			notifications.success(creating ? m.servers_peer_added() : m.servers_peer_updated());
			props.onclose();
			if (created) props.oncreated?.(created, d.description);
		} catch (e) {
			const error = e instanceof Error ? e.message : creating ? m.servers_peer_add_failed() : m.system_tunnels_save_failed();
			saveError = () => m.servers_wg_save_failed({ error });
		} finally {
			busy = false;
		}
	}
</script>

<EditorShell
	title={creating ? m.servers_peer_add_title() : m.servers_peer_edit_title()}
	description={m.servers_wg_peer_editor_desc()}
	{dirty}
	locked={busy}
	onclose={props.onclose}
>
	<Input
		label={m.servers_peer_label_desc()}
		id="wg-peer-desc"
		placeholder={m.servers_peer_desc_placeholder()}
		fullWidth
		bind:value={draft.description}
	/>
	<Input
		label="Tunnel IP (CIDR)"
		id="wg-peer-ip"
		placeholder="10.0.0.2/32"
		help={m.servers_peer_ip_hint()}
		spellcheck={false}
		error={ipError ?? undefined}
		fullWidth
		bind:value={draft.tunnelIP}
	/>
	<Input
		label={m.servers_peer_label_dns()}
		id="wg-peer-dns"
		placeholder="192.168.1.1"
		help={creating ? m.servers_peer_dns_empty_hint() : m.servers_peer_dns_used_hint()}
		spellcheck={false}
		disabled={draft.useRouterDNS}
		error={dnsError ?? undefined}
		fullWidth
		bind:value={draft.dns}
	/>
	{#if routerIP}
		<Toggle
			label={m.servers_peer_router_dns({ ip: routerIP })}
			spinner="none"
			help={routerDnsHint()}
			checked={draft.useRouterDNS}
			size="sm"
			onchange={(on) => {
				draft.useRouterDNS = on;
				draft.dns = on ? routerIP : '';
			}}
		/>
	{/if}
	<PeerNetworksFields
		bind:clientAllowedIPs={draft.clientAllowedIPs}
		bind:remoteSubnets={draft.remoteSubnets}
		disabled={!opened.hasRecord}
		idPrefix="wg-peer"
		{loadPresets}
	/>
	{#if sigShown}
		<PeerSignatureEditor
			profile={draft.sigProfile}
			packets={draft.sigPackets}
			onchange={(n) => {
				draft.sigProfile = n.profile;
				draft.sigPackets = n.packets;
			}}
		/>
	{/if}
	{#if saveError}
		<p class="field-callout-warn" role="alert">{uiText(saveError)}</p>
	{/if}

	{#snippet actions(cancel)}
		<Button
			variant="primary"
			onclick={save}
			loading={busy}
			disabled={busy || sigOver || !!ipError || !!dnsError || !!netError}
		>
			{creating ? m.common_add() : m.common_save()}
		</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>
