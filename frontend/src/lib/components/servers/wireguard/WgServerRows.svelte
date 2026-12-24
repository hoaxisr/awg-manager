<script lang="ts">
	// Строки раздела сервера WireGuard «подпись — значение»: адрес и порт, адрес
	// для клиентов, выход клиентов, политика, сводка обфускации (только наш).
	import { m } from '$lib/i18n';
	import type { ASCParams, ManagedServer, WireguardServer } from '$lib/types';
	import { api } from '$lib/api/client';
	import { VersionBadge } from '$lib/components/ui';
	import { classifyAwgVersionFromAsc } from '$lib/utils/classifyAwgVersion';
	import { formatHostPort } from '$lib/utils/endpoint';
	import { maskToPrefix, resolveNatMode } from '$lib/utils/network';

	interface Common {
		/** Хост для клиентов (endpoint, KeenDNS или WAN IP); пусто — неизвестен. */
		clientHost: string;
		/** Имя KeenDNS при прямом доступе — ссылкой. */
		keenDns: string;
		/** Запрос WAN IP не удался. */
		wanFailed: boolean;
		/** Сегменты LAN: имя → подпись. */
		lanSegmentOptions: { value: string; label: string }[];
		/** Растёт после записи обфускации — сводку перечитать. */
		ascRev: number;
	}
	type Props = Common & ({ kind: 'managed'; server: ManagedServer } | { kind: 'system'; server: WireguardServer });

	const props: Props = $props();

	const managed = $derived(props.kind === 'managed' ? props.server : null);
	const system = $derived(props.kind === 'system' ? props.server : null);
	const address = $derived(props.server.address);
	const port = $derived(props.server.listenPort);
	const clientHost = $derived(props.clientHost);
	const keenDns = $derived(props.keenDns);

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
	$effect(() => {
		const id = ascId;
		void props.ascRev;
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
</script>

<div class="kv-row">
	<span class="kv-label">{m.servers_wg_row_address()}</span>
	<span class="kv-value kv-mono">{address ? `${address}/${maskToPrefix(props.server.mask)}` : '—'} · {m.servers_wg_port({ port })}</span>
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
