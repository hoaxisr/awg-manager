<script lang="ts">
	import { page } from '$app/stores';
	import { goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { onMount, setContext } from 'svelte';
	import { api } from '$lib/api/client';
	import type { TunnelListItem, SingboxTunnel, Subscription } from '$lib/types';
	import type { DiagnosticsTargetSeed } from '$lib/stores/diagnostics';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { byId, activeNavItemId } from '$lib/components/layout/navMenu';
	import { Button } from '$lib/components/ui';
	import { LogsTerminal } from '$lib/components/diagnostics';

	import ConnectionsTab from './ConnectionsTab.svelte';
	import ChecksTab from './ChecksTab.svelte';
	import { initialDiagnosticsTab, legacyTabRedirect, type ActiveTab } from './initialTab';
	import DnsInfoTab from './DnsInfoTab.svelte';
	import KeenDnsCloudTab from './KeenDnsCloudTab.svelte';
	import { MonitoringTab } from '$lib/components/pingcheck';

	setContext('awgm:diagnostics-page-header', true);

	function singboxKind(protocol: string, security?: string): string {
		if (protocol === 'vless' && security === 'reality') return 'xray';
		if (protocol === 'vless') return 'vless';
		if (protocol === 'hysteria2') return 'hy2';
		if (protocol === 'naive') return 'ss';
		return protocol;
	}

	const activeTab = $derived(initialDiagnosticsTab($page.url.searchParams.get('tab')));
	let tunnels = $state<DiagnosticsTargetSeed[]>([]);

	const tabLabels = $derived<Record<ActiveTab, string>>({
		logs: m.diag_tab_logs(),
		monitoring: m.diag_tab_monitoring(),
		connections: m.diag_tab_connections(),
		checks: m.diag_tab_checks(),
		dns: m.diag_tab_dns(),
		system: m.diag_tab_system(),
		keendns: m.diag_tab_keendns(),
	});

	onMount(async () => {
		const redirect = legacyTabRedirect($page.url.searchParams.get('tab'));
		if (redirect) void goto(redirect, { replaceState: true });
		// Combine three target sources for the diagnostics rail:
		//   1. AWG/managed tunnels (snap.tunnels) — system NativeWG and external
		//      adopted tunnels are excluded; diagnostics must not run against them.
		//   2. Sing-box tunnels (one row per outbound).
		//   3. Active+enabled subscription members (sing-box prefixed).
		// Failures in optional sources degrade silently to empty list.
		try {
			const [snap, singboxTunnels, subscriptions] = await Promise.all([
				api.getTunnelsAll(),
				api.singboxListTunnels().catch(() => [] as SingboxTunnel[]),
				api.listSubscriptions().catch(() => [] as Subscription[]),
			]);

			const awg: DiagnosticsTargetSeed[] = (snap.tunnels ?? []).map((t: TunnelListItem) => ({
				id: t.id,
				name: t.name,
				status: t.status,
				kind: t.awgVersion ?? 'awg',
			}));

			const singbox: DiagnosticsTargetSeed[] = singboxTunnels.map((t) => ({
				id: `singbox:${t.tag}`,
				name: t.tag,
				status: t.running ? 'running' : 'stopped',
				kind: singboxKind(t.protocol, t.security),
			}));

			const subscriptionMembers: DiagnosticsTargetSeed[] = [];
			for (const sub of subscriptions) {
				if (!sub.enabled) continue;
				const activeTag =
					(sub.activeMember && sub.memberTags.includes(sub.activeMember) ? sub.activeMember : sub.memberTags[0]) ?? '';
				if (!activeTag) continue;
				const activeMember = (sub.members ?? []).find((member) => member.tag === activeTag);
				subscriptionMembers.push({
					id: `singbox:${activeTag}`,
					// Prefer subscription label so the user sees the subscription
					// name rather than a raw outbound tag.
					name: sub.label || activeMember?.label || activeTag,
					kind: activeMember?.protocol ? singboxKind(activeMember.protocol) : undefined,
					// Members are checked through the sing-box process,
					// so default to 'running' for rail visibility.
					status: 'running',
				});
			}

			// Subscription members come before raw sing-box tunnels so their
			// friendly names win the dedup map when the ids collide.
			const uniq = new Map<string, DiagnosticsTargetSeed>();
			for (const t of [...awg, ...subscriptionMembers, ...singbox]) {
				if (!uniq.has(t.id)) uniq.set(t.id, t);
			}
			tunnels = Array.from(uniq.values());
		} catch {
			tunnels = [];
		}
	});

	const selected = $derived(byId.get(activeNavItemId($page.url) ?? '')?.label() ?? tabLabels[activeTab]);
</script>

<svelte:head>
	<title>{selected} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={selected}>
		{#snippet actions()}
			{#if activeTab === 'keendns'}
				<Button variant="secondary" onclick={() => goto('/servers?type=dispatcher')}>
					{m.servers_ext_lbl_dispatcher_rail_title()}
				</Button>
			{/if}
		{/snippet}
	</PageHeader>

	{#if activeTab === 'logs'}
		<!-- Журнал — только действия приложения; логи sing-box смотрятся на своих
		     вкладках (Sing-box: TProxy → «Логи», Sing-box: FakeIP → «Журнал»). -->
		<LogsTerminal lockBucket="app" />
	{:else if activeTab === 'monitoring'}
		<MonitoringTab />
	{:else if activeTab === 'connections'}
		<ConnectionsTab />
	{:else if activeTab === 'checks'}
		<ChecksTab {tunnels} />
	{:else if activeTab === 'keendns'}
		<KeenDnsCloudTab />
	{:else if activeTab === 'dns'}
		<DnsInfoTab />
	{:else if activeTab === 'system'}
		{#await import('$lib/components/system/SystemTab.svelte') then { default: SystemTab }}
			<SystemTab />
		{/await}
	{/if}
</PageContainer>
