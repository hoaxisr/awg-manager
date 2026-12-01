<script lang="ts">
	import { page } from '$app/stores';
	import { goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import type { TunnelListItem, SingboxTunnel, Subscription } from '$lib/types';
	import type { DiagnosticsTargetSeed } from '$lib/stores/diagnostics';
	import { EmptyState, PageContainer, PageHeader } from '$lib/components/layout';
	import { Button, Tabs } from '$lib/components/ui';
	import { LogsTerminal } from '$lib/components/diagnostics';
	import { settings, usageLevel } from '$lib/stores/settings';
	import ConnectionsTab from './ConnectionsTab.svelte';
	import ChecksTab from './ChecksTab.svelte';
	import AwgConfigAnalyzerTab from './AwgConfigAnalyzerTab.svelte';
	import AboutDeviceTab from './AboutDeviceTab.svelte';
	import DnsInfoTab from './DnsInfoTab.svelte';
	import KeenDnsCloudTab from './KeenDnsCloudTab.svelte';
	import { MonitoringTab } from '$lib/components/pingcheck';

	type ActiveTab = 'logs' | 'monitoring' | 'connections' | 'checks' | 'about' | 'warpscout' | 'awgConfig' | 'dns' | 'system' | 'keendns';

	function initialDiagnosticsTab(): ActiveTab {
		const tab = $page.url.searchParams.get('tab');

		if (tab === 'monitoring') return 'monitoring';
		if (tab === 'connections') return 'connections';
		if (tab === 'checks') return 'checks';
		if (tab === 'about') return 'about';
		if (tab === 'warpscout') return 'warpscout';
		if (tab === 'awgConfig') return 'awgConfig';
		if (tab === 'dns') return 'dns';
		if (tab === 'system') return 'system';
		if (tab === 'keendns') return 'keendns';

		// legacy aliases, чтобы первый render тоже сразу попадал в checks
		if (tab === 'tests' || tab === 'dnscheck') return 'checks';

		return 'logs';
	}

	function singboxKind(protocol: string, security?: string): string {
		if (protocol === 'vless' && security === 'reality') return 'xray';
		if (protocol === 'vless') return 'vless';
		if (protocol === 'hysteria2') return 'hy2';
		if (protocol === 'naive') return 'ss';
		return protocol;
	}

	let activeTab = $state<ActiveTab>(initialDiagnosticsTab());
	let tunnels = $state<DiagnosticsTargetSeed[]>([]);

	const tabLabels = $derived<Record<ActiveTab, string>>({
		logs: m.diag_tab_logs(),
		monitoring: m.diag_tab_monitoring(),
		connections: m.diag_tab_connections(),
		checks: m.diag_tab_checks(),
		about: m.diag_tab_about(),
		warpscout: m.diag_tab_warpscout(),
		awgConfig: m.diag_tab_awg_config(),
		dns: m.diag_tab_dns(),
		system: m.diag_tab_system(),
		keendns: m.diag_tab_keendns(),
	});

	const diagnosticsTabs = $derived.by((): { id: ActiveTab; label: string }[] => {
		const base: { id: ActiveTab; label: string }[] = [
			{ id: 'logs', label: tabLabels.logs },
			{ id: 'monitoring', label: tabLabels.monitoring },
			{ id: 'connections', label: tabLabels.connections },
			{ id: 'checks', label: tabLabels.checks },
			{ id: 'about', label: tabLabels.about },
			{ id: 'warpscout', label: tabLabels.warpscout },
			{ id: 'keendns', label: tabLabels.keendns },
		];
		if ($usageLevel === 'expert') {
			base.push({ id: 'awgConfig', label: tabLabels.awgConfig });
		}
		if ($usageLevel === 'expert') {
			base.push({ id: 'dns', label: tabLabels.dns });
			base.push({ id: 'system', label: tabLabels.system });
		}
		return base;
	});

	$effect(() => {
		// Пока настройки не загружены usageLevel имеет fallback 'advanced'
		// и guard может преждевременно сбросить awgConfig на logs + вычистить URL.
		// Ждём загрузки settings — Tabs сам восстановит вкладку из URL.
		if ($settings === null) return;
		if ($usageLevel === 'expert') return;
		if (activeTab === 'awgConfig' || activeTab === 'dns' || activeTab === 'system') {
			activeTab = 'logs';
		}
		const tab = $page.url.searchParams.get('tab');
		if (tab === 'awgConfig' || tab === 'dns' || tab === 'system') {
			const url = new URL($page.url);
			url.searchParams.delete('tab');
			url.searchParams.delete('view');
			const q = url.searchParams.toString();
			const target = url.pathname + (q ? `?${q}` : '') + url.hash;
			void goto(target, { replaceState: true, keepFocus: true, noScroll: true });
		}
	});

	// Legacy URL sanitizer — rewrite ?tab=tests / ?tab=dnscheck (which used
	// to render the health rail inside the logs tab) to ?tab=checks BEFORE
	// the Tabs primitive reads the URL. Runs synchronously at init.
	{
		const sp = new URLSearchParams($page.url.search);
		const t = sp.get('tab');
		if (t === 'tests' || t === 'dnscheck') {
			sp.set('tab', 'checks');
			const url = $page.url.pathname + (sp.toString() ? `?${sp}` : '') + $page.url.hash;
			void goto(url, { replaceState: true, keepFocus: true, noScroll: true });
		}
	}

	onMount(async () => {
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

			// wdtt-raw — зеркало прокси-выхода, диагностика его не проверяет (F588).
			const awg: DiagnosticsTargetSeed[] = (snap.tunnels ?? []).filter((t: TunnelListItem) => t.backend !== 'wdtt-raw').map((t: TunnelListItem) => ({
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
					(sub.activeMember && sub.memberTags.includes(sub.activeMember)
						? sub.activeMember
						: sub.memberTags[0]) ?? '';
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

	const pageTitle = $derived(m.diag_page_title({ section: tabLabels[activeTab] }));
</script>

<svelte:head>
	<title>{pageTitle} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_tools()} />

	<Tabs
		tabs={diagnosticsTabs}
		active={activeTab}
		onchange={(id) => (activeTab = id as ActiveTab)}
		urlParam="tab"
		persistKey="diagnostics-sections"
		memoryReady={$settings !== null}
		defaultTab="logs"
	/>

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
	{:else if activeTab === 'about'}
		<AboutDeviceTab />
	{:else if activeTab === 'warpscout'}
		{#await import('$lib/components/warpscout/WarpScoutTab.svelte') then { default: WarpScoutTab }}
			<WarpScoutTab />
		{:catch}
			<!-- После самообновления чанк с прежним хэшем отдаёт 404. -->
			<EmptyState title={m.diag_tab_load_failed_title()} description={m.diag_tab_load_failed_desc()}>
				{#snippet action()}
					<Button variant="primary" onclick={() => location.reload()}>{m.diag_tab_reload_page()}</Button>
				{/snippet}
			</EmptyState>
		{/await}
	{:else if activeTab === 'awgConfig'}
		<AwgConfigAnalyzerTab />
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
