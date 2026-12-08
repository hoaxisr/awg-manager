<script lang="ts">
	import { onMount, onDestroy, untrack } from 'svelte';
	import { startVisiblePoll } from '$lib/utils/visiblePoll';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { tunnels } from '$lib/stores/tunnels';
	import { systemInfo as systemInfoStore } from '$lib/stores/system';
	import { notifications } from '$lib/stores/notifications';
	import { api } from '$lib/api/client';
	import {
		TunnelListTrafficCell,
		TunnelPingButton,
		TunnelTitleRow,
		TunnelMetaText,
		TunnelToolbarViewRow,
		DefaultRouteBadge,
		TunnelCardSkeleton,
	} from '$lib/components/tunnels';
	import { TunnelListActions } from '$lib/components/ui';
	import { PageContainer, PageHeader, EmptyState, WelcomeBanner } from '$lib/components/layout';
	import { tunnelsSkeletonCount, clampSkeletonCount } from '$lib/stores/skeletonCounts';
	import {
		TrafficSparkline,
		Badge,
		Tabs,
		Toggle,
		StatusDot,
		Stat,
		StatStrip,
		LayoutViewToggle,
		TableSortHeader,
	} from '$lib/components/ui';
	import { singboxDelayHistory, singboxStatus, singboxTraffic, singboxTunnels } from '$lib/stores/singbox';
	import { awg3Tunnels } from '$lib/stores/awg3';
	import { Awg3TunnelsSection, Awg3ImportModal } from '$lib/components/awg3';
	import { getTrafficRates, getTrafficSparklineSeries, subscribeTraffic } from '$lib/stores/traffic';
	import { usageLevel, settings } from '$lib/stores/settings';
	import { isSectionVisible } from '$lib/types/usageLevel';
	import { subscriptionsStore } from '$lib/stores/subscriptions';
	import SubscriptionsTabSection from '$lib/components/subscriptions/SubscriptionsTabSection.svelte';
	import SingboxTunnelsTabSection from '$lib/components/singbox/SingboxTunnelsTabSection.svelte';
	import AwgTunnelsTabSection from '$lib/components/tunnels/AwgTunnelsTabSection.svelte';
	import { fircOwnsRouting as engineIsFirc, fircStatus, refreshFircStatus, watchFircStatus } from '$lib/stores/firc';
	import { singboxRouter } from '$lib/stores/singboxRouter';
	import TunnelPageModals from '$lib/components/tunnels/TunnelPageModals.svelte';
	import type { TunnelPageModalsContext } from '$lib/components/tunnels/tunnelPageModalsContext';
	import {
		buildSingboxDelayMap,
		computeAwgSummaryPeak,
		computeAwgTrafficLeader,
		computeSingboxTunnelListStats,
		computeSubscriptionsTrafficStats,
		externalActive,
		externalStatusLabel,
		externalStatusVariant,
		isManagedTunnelOn,
		managedRouteMeta,
		sortFilterAwgList,
		sortFilterExternalList,
		sortFilterSingboxTunnels,
		sortFilterSubscriptionsActiveCards,
		sortFilterSubscriptionsListRows,
		sortFilterSystemList,
		systemStatusLabel,
		systemStatusVariant,
	} from '$lib/components/tunnels/tunnelPageSelectors';
	import type { AwgTabContext } from '$lib/components/tunnels/awgTabContext';
	import type { ExternalTunnel, Subscription, SubscriptionMember, SystemTunnel, TunnelListItem } from '$lib/types';
	import { formatDuration, formatRelativeTime, secondsSince } from '$lib/utils/format';
	import { showOutboundReferencedError } from '$lib/utils/outboundReferenced';
	import {
		awgConnectivityDown,
		awgListShowsPingButton,
		awgPingStatusNote,
		awgRecoveringVisual,
		awgShowConnectivityRow,
		awgToggleTint,
	} from '$lib/utils/awgPingStatus';
	import { awgManagedStatusDot } from '$lib/utils/statusDot';
	import { resolveSubscriptionMemberTag, subscriptionName } from '$lib/utils/subscriptionMember';
	import { nativewgUnavailableHint } from '$lib/utils/backendAvailability';
	import {
		SINGBOX_LAYOUT_STORAGE_KEY,
		parseSingboxLayoutMode,
		readTunnelMobileLayout,
		subscribeTunnelMobileLayout,
		type SingboxLayoutMode,
		type TunnelRenderMode,
	} from '$lib/constants/singboxLayout';
	import { isMockDevMode as getIsMockDevMode } from '$lib/env';
	import { Eye, EyeOff, Server, Upload, LayoutGrid, Link, Globe, TriangleAlert } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { isAutoSelectMode } from '$lib/utils/subscriptionMode';
	import { tunnelEngineVisibility, shouldShowSingboxListTab } from '$lib/utils/tunnelTabVisibility';
	import {
		awgTunnelTableSort,
		singboxSubscriptionTableSort,
		singboxTunnelTableSort,
		type AwgTunnelSortKey,
		type SingboxTunnelSortKey,
		type SubscriptionSortKey,
	} from '$lib/stores/tunnelTableSort';

	type TunnelTab = 'awg' | 'singbox' | 'subscriptions' | 'awg3';
	type AwgTunnelViewMode = 'cards' | 'compact' | 'list';
	type TunnelSurfaceLayout = SingboxLayoutMode | 'cards';

	function resolveTunnelRenderMode(mobile: boolean, layout: TunnelSurfaceLayout): TunnelRenderMode {
		if (layout === 'list') return mobile ? 'list-card' : 'table';
		if (layout === 'dense' || layout === 'cards') return 'dense';
		return 'compact';
	}
	type EndpointScope = 'managed' | 'system' | 'external';

	const AWG_TUNNEL_VIEW_STORAGE_KEY = 'awg_tunnel_view_mode';
	const SINGBOX_TUNNELS_LAYOUT_STORAGE_KEY = 'singbox_tunnels_layout_mode';
	const SINGBOX_SUBSCRIPTIONS_LAYOUT_STORAGE_KEY = 'singbox_subscriptions_layout_mode';
	const AWG3_TUNNELS_LAYOUT_STORAGE_KEY = 'awg3_tunnels_layout_mode';
	const isMockDevMode = getIsMockDevMode();

	// Polling-store subscription: first subscriber triggers the fetch,
	// the last unsubscribe stops polling. `$tunnels` yields a
	// PollingState<TunnelsSnapshot> — unwrap below.
	let unsubTunnels: (() => void) | undefined;
	onMount(() => {
		unsubTunnels = tunnels.subscribe(() => {});
	});
	onDestroy(() => {
		unsubTunnels?.();
	});
	$effect(() => {
		if (!isSectionVisible($usageLevel, 'singboxTunnels')) return;
		return watchFircStatus();
	});

	let trafficTick = $state(0);
	let unsubTraffic: (() => void) | undefined;
	onMount(() => {
		unsubTraffic = subscribeTraffic(() => {
			trafficTick += 1;
		});
	});
	onDestroy(() => unsubTraffic?.());

	let sysInfo = $derived($systemInfoStore.data);
	let tunnelSnap = $derived($tunnels);
	let awgList = $derived(tunnelSnap.data?.tunnels ?? []);
	let externalList = $derived(tunnelSnap.data?.external ?? []);
	let systemList = $derived(tunnelSnap.data?.system ?? []);
	const awgConnectivityStore = tunnels.connectivityMap;
	let awgConnectivityMap = $derived($awgConnectivityStore);
	// Wait for both system info AND the first tunnels snapshot before leaving
	// the loading state — otherwise sysInfo arrives first and the empty-state
	// flashes until /api/tunnels/all lands.
	let loading = $derived(
		!sysInfo ||
		tunnelSnap.status === 'idle' ||
		tunnelSnap.status === 'loading',
	);

	const goArch = $derived(sysInfo?.goArch ?? '');
	let singboxStatusState = $derived($singboxStatus);
	const singboxInstalled = $derived($singboxStatus.data?.installed ?? false);
	const singboxStatusLoading = $derived(
		singboxStatusState.lastFetchedAt === 0 &&
		(singboxStatusState.status === 'idle' || singboxStatusState.status === 'loading'),
	);

	let showUnsupportedBlock = $derived(
		sysInfo !== null &&
		!sysInfo.kernelModuleExists &&
		!sysInfo.kernelModuleLoaded &&
		!sysInfo.backendAvailability?.nativewg
	);

	let toggleLoading = $state<Record<string, boolean>>({});
	let pingChecking = $state<Record<string, boolean>>({});
	let connectivitySettingsOpen = $state(false);
	let connectivitySettingsTunnel = $state<TunnelListItem | null>(null);
	let deleteLoading = $state<Record<string, boolean>>({});
	let deleteConfirmId = $state<string | null>(null);
	let unlockConfirmId = $state<string | null>(null);
	let referencedDetails = $state<import('$lib/types').TunnelReferencedError | null>(null);
	let referencedTunnelName = $state<string>('');

	let detailId = $state<string | null>(null);
	let singboxDetailTag = $state<string | null>(null);
	let awgDiagnosticsTarget = $state<{ id: string; name: string; kind: 'awg' | 'system' } | null>(null);
	let endpointVisibility = $state<Record<string, boolean>>({});
	let awgListSearchQuery = $state('');
	let singboxTunnelsSearchQuery = $state('');
	let singboxSubscriptionsSearchQuery = $state('');
	let awg3TunnelsSearchQuery = $state('');

	function endpointVisibilityKey(scope: EndpointScope, id: string): string {
		return `${scope}:${id}`;
	}

	function endpointVisible(scope: EndpointScope, id: string): boolean {
		return endpointVisibility[endpointVisibilityKey(scope, id)] ?? false;
	}

	function toggleEndpointVisible(scope: EndpointScope, id: string): void {
		const key = endpointVisibilityKey(scope, id);
		endpointVisibility = {
			...endpointVisibility,
			[key]: !endpointVisibility[key],
		};
	}

	function endpointHost(endpoint?: string | null): string {
		const value = endpoint ?? '';
		const match = value.match(/^(?:\[([^\]]+)\]|([^:]+)):(\d+)$/);
		if (match) return match[1] || match[2] || value;
		return value;
	}

	function endpointPort(endpoint?: string | null): string {
		const value = endpoint ?? '';
		const match = value.match(/:(\d+)$/);
		return match ? match[1] : '';
	}

	function openDetail(id: string) {
		detailId = id;
		singboxDetailTag = null;
		const url = new URL(window.location.href);
		url.searchParams.set('detail', id);
		url.searchParams.delete('sbDetail');
		history.replaceState(history.state, '', url);
	}

	function closeDetail() {
		detailId = null;
		const url = new URL(window.location.href);
		url.searchParams.delete('detail');
		history.replaceState(history.state, '', url);
	}

	function openAwgDiagnostics(id: string, name: string, kind: 'awg' | 'system' = 'awg'): void {
		awgDiagnosticsTarget = { id, name, kind };
	}

	function closeAwgDiagnostics(): void {
		awgDiagnosticsTarget = null;
	}

	function openSingboxDetail(tag: string) {
		singboxDetailTag = tag;
		detailId = null;
		const url = new URL(window.location.href);
		url.searchParams.set('sbDetail', tag);
		url.searchParams.delete('detail');
		history.replaceState(history.state, '', url);
	}

	function closeSingboxDetail() {
		singboxDetailTag = null;
		const url = new URL(window.location.href);
		url.searchParams.delete('sbDetail');
		history.replaceState(history.state, '', url);
	}

	// Sync from URL on mount + whenever the page store changes (back/forward).
	$effect(() => {
		const awgQ = $page.url.searchParams.get('detail');
		const sbQ = $page.url.searchParams.get('sbDetail');
		detailId = awgQ && awgQ.length > 0 ? awgQ : null;
		singboxDetailTag = sbQ && sbQ.length > 0 ? sbQ : null;
	});

	async function markAsServer(id: string) {
		try {
			await api.markServerInterface(id);
			// markServerInterface returns fresh ServersSnapshot; the tunnels
			// list also changes (the system card disappears) — invalidate.
			tunnels.invalidate();
			notifications.success(m.tunnels_moved_to_servers({ name: id }));
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.tunnels_move_to_servers_failed());
		}
	}

	async function checkPing(id: string) {
		if (pingChecking[id]) return;
		pingChecking[id] = true;
		try {
			const result = await api.checkConnectivity(id);
			tunnels.updateConnectivity(id, result.connected, result.latency ?? null);
		} catch {
			tunnels.updateConnectivity(id, false, null);
		} finally {
			pingChecking[id] = false;
		}
	}

	function openConnectivitySettings(tunnel: TunnelListItem): void {
		connectivitySettingsTunnel = tunnel;
		connectivitySettingsOpen = true;
	}

	function closeConnectivitySettings(): void {
		connectivitySettingsOpen = false;
		connectivitySettingsTunnel = null;
	}

	async function handleToggleOnOff(id: string) {
		const tunnel = awgList.find(t => t.id === id);
		if (!tunnel) return;
		// needs_start is NOT "on" — it means "intent up but not actually running",
		// so the toggle should show OFF and the click should fire Start, not Stop.
		const isOn = ['running', 'starting', 'broken'].includes(tunnel.status);
		toggleLoading = { ...toggleLoading, [id]: true };
		try {
			if (isOn) {
				await tunnels.stop(id);
				notifications.success(m.tunnels_stopped_toast());
			} else {
				await tunnels.start(id);
				notifications.success(m.tunnels_started_toast());
			}
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.common_error());
		} finally {
			const { [id]: _, ...rest } = toggleLoading;
			toggleLoading = rest;
		}
	}

	function requestDelete(id: string) {
		deleteConfirmId = id;
	}

	// Замок на карточке (#818). Включение — сразу, снятие — через подтверждение:
	// защита затем и ставится, чтобы её нельзя было снять случайным кликом.
	function handleLockClick(id: string) {
		if (awgList.find((t) => t.id === id)?.locked) {
			unlockConfirmId = id;
			return;
		}
		void setLock(id, true);
	}

	async function setLock(id: string, locked: boolean) {
		try {
			await api.setTunnelLock(id, locked);
			notifications.success(locked ? m.tunnels_lock_on_toast() : m.tunnels_lock_off_toast());
		} catch (e) {
			notifications.error(e instanceof Error ? e.message : m.tunnels_lock_failed());
		}
	}

	async function handleDelete(id: string) {
		deleteConfirmId = null;
		deleteLoading = { ...deleteLoading, [id]: true };
		try {
			const result = await tunnels.remove(id);
			if (result.success && result.verified) {
				notifications.success(m.tunnels_deleted_toast());
			} else {
				notifications.error(m.tunnels_delete_unverified());
			}
		} catch (e) {
			if (e instanceof Error && e.message === 'tunnel_referenced') {
				const refErr = e as Error & {
					details: import('$lib/types').TunnelReferencedError;
				};
				referencedDetails = refErr.details;
				referencedTunnelName = awgList.find((t) => t.id === id)?.name ?? id;
			} else {
				notifications.error(e instanceof Error ? e.message : m.tunnels_delete_failed());
			}
		} finally {
			const { [id]: _, ...rest } = deleteLoading;
			deleteLoading = rest;
		}
	}

	async function confirmUnlock() {
		const id = unlockConfirmId;
		unlockConfirmId = null;
		if (id) await setLock(id, false);
	}

	// Polling-store subscriptions for sing-box status + tunnels list.
	// First subscribe triggers fetch; last unsubscribe stops polling.
	let unsubSingboxStatus: (() => void) | undefined;
	let unsubSingboxTunnels: (() => void) | undefined;
	let unsubAwg3Tunnels: (() => void) | undefined;
	onMount(() => {
		unsubSingboxStatus = singboxStatus.subscribe(() => {});
		unsubSingboxTunnels = singboxTunnels.subscribe(() => {});
		unsubAwg3Tunnels = awg3Tunnels.subscribe(() => {});
	});
	onDestroy(() => {
		unsubSingboxStatus?.();
		unsubSingboxTunnels?.();
		unsubAwg3Tunnels?.();
	});

	let singboxTunnelsList = $derived($singboxTunnels.data ?? []);
	let awg3List = $derived($awg3Tunnels.data ?? []);
	let singboxTunnelsInitialLoading = $derived(
		$singboxTunnels.data === null &&
		($singboxTunnels.status === 'idle' || $singboxTunnels.status === 'loading'),
	);

	const singboxTunnelListStats = $derived.by(() => {
		void trafficTick;
		return computeSingboxTunnelListStats(singboxTunnelsList, $singboxTraffic, $singboxDelayHistory);
	});

	let subscriptionsState = $derived($subscriptionsStore);
	let subscriptionsList = $derived(subscriptionsState.data ?? []);
	let subscriptionsInitialLoading = $derived(
		subscriptionsState.data === null &&
		(subscriptionsState.status === 'idle' || subscriptionsState.status === 'loading'),
	);
	let subscriptionsFetchFailed = $derived(
		subscriptionsState.data === null && subscriptionsState.status === 'error',
	);
	let createModalOpen = $state(false);
	let wizardPreselect = $state<'choose' | 'single' | 'inline' | 'url'>('choose');

	function openWizard(preselect: 'choose' | 'single' | 'inline' | 'url'): void {
		wizardPreselect = preselect;
		createModalOpen = true;
	}

	// Импорт AWG3: модалка живёт на странице, входы — меню «Создать»,
	// empty-state и вкладка WG endpoints.
	let awg3ImportOpen = $state(false);

	function openAwg3Import(): void {
		awg3ImportOpen = true;
	}

	let pendingSubscriptionDelete = $state<string | null>(null);
	let deletingSubscription = $state(false);

	function requestSubscriptionDelete(id: string): void {
		pendingSubscriptionDelete = id;
	}
	async function confirmSubscriptionDelete(): Promise<void> {
		if (!pendingSubscriptionDelete || deletingSubscription) return;
		const id = pendingSubscriptionDelete;
		deletingSubscription = true;
		try {
			await api.deleteSubscription(id);
			pendingSubscriptionDelete = null;
			await subscriptionsStore.refetch();
		} catch (e) {
			const name = pendingSubscriptionLabel || id;
			if (showOutboundReferencedError(e, name, m.tunnels_entity_subscription())) {
				pendingSubscriptionDelete = null;
			} else {
				notifications.error(e instanceof Error ? e.message : m.tunnels_subscription_delete_failed());
			}
		} finally {
			deletingSubscription = false;
		}
	}
	const pendingSubscriptionLabel = $derived.by(() => {
		const id = pendingSubscriptionDelete;
		if (!id) return '';
		const s = subscriptionsList.find((x) => x.id === id);
		return s ? subscriptionName(s) : id;
	});

	// Указатель «сейчас активен» меняет сам sing-box, и не чаще своего
	// urltest-интервала (IntervalSec, по умолчанию 60 с). Прежние 5 с
	// опрашивали значение в 12 раз чаще, чем оно способно измениться, —
	// и это на ГЛАВНОЙ, то есть на вкладке, которую держат открытой.
	// На странице подписки шаг оставлен прежним: туда заходят осознанно
	// и ненадолго.
	const URLTEST_POLL_MS = 30_000;

	let liveActives = $state<Record<string, string>>({});

	$effect(() => {
		const urltestSubs = ($subscriptionsStore.data ?? []).filter(
			(s) => s.enabled && isAutoSelectMode(s.mode),
		);
		if (urltestSubs.length === 0) {
			liveActives = {};
			return;
		}
		let cancelled = false;
		const tick = async (): Promise<void> => {
			try {
				const results = await Promise.all(
					urltestSubs.map((s) =>
						api
							.getSubscriptionActiveNow(s.id)
							.then((r) => [s.id, r.now] as const)
							.catch(() => [s.id, ''] as const),
					),
				);
				if (cancelled) return;
				const next: Record<string, string> = {};
				for (const [id, now] of results) {
					if (now) next[id] = now;
				}
				liveActives = next;
			} catch {
				/* ignore — keep last known */
			}
		};
		const stop = startVisiblePoll(tick, URLTEST_POLL_MS);
		return () => {
			cancelled = true;
			stop();
		};
	});

	const subscriptionsActiveCards = $derived(
		($subscriptionsStore.data ?? [])
			// Selector-mode subs ship with activeMember="" — resolve first member instead of hiding the card.
			.filter((s) => s.enabled && (s.members?.length ?? 0) > 0)
			.map((s) => {
				const tag = resolveSubscriptionMemberTag(s, liveActives[s.id] || null);
				let member = s.members?.find((mm) => mm.tag === tag);
				if (!member && isMockDevMode && s.members?.length) {
					const first = s.members[0];
					member = tag
						? { ...first, tag, label: first.label || tag }
						: first;
				}
				return member ? { subscription: s, activeMember: member } : null;
			})
			.filter((x): x is { subscription: Subscription; activeMember: SubscriptionMember } => x !== null),
	);

	const subscriptionActiveIds = $derived(
		new Set(subscriptionsActiveCards.map((card) => card.subscription.id)),
	);

	const subscriptionsListRows = $derived(
		subscriptionsList.filter((subscription) => !subscriptionActiveIds.has(subscription.id)),
	);

	const singboxSubscriptionsTrafficStats = $derived.by(() => {
		void trafficTick;
		return computeSubscriptionsTrafficStats(
			subscriptionsList,
			subscriptionsActiveCards,
			subscriptionsListRows,
			liveActives,
			$singboxTraffic,
			$singboxDelayHistory,
		);
	});

	// Tabs
	let activeTab = $state<TunnelTab>('awg');
	let awgViewMode = $state<AwgTunnelViewMode>('compact');
	let awgViewModeReady = false;
	let isAwgMobile = $state(readTunnelMobileLayout());
	let showAwgViewModeSwitch = $derived($usageLevel !== 'basic');
	let singboxTunnelsLayoutMode = $state<SingboxLayoutMode>('compact');
	let singboxSubscriptionsLayoutMode = $state<SingboxLayoutMode>('compact');
	let awg3TunnelsLayoutMode = $state<SingboxLayoutMode>('compact');
	let singboxTunnelsLayoutReady = false;
	let singboxSubscriptionsLayoutReady = false;
	let awg3TunnelsLayoutReady = false;
	let showSingboxListOption = $derived($usageLevel !== 'basic');
	let singboxTunnelsEffectiveLayout = $derived<SingboxLayoutMode>(
		!showSingboxListOption && singboxTunnelsLayoutMode === 'list'
			? 'compact'
			: singboxTunnelsLayoutMode,
	);
	let singboxSubscriptionsEffectiveLayout = $derived<SingboxLayoutMode>(
		!showSingboxListOption && singboxSubscriptionsLayoutMode === 'list'
			? 'compact'
			: singboxSubscriptionsLayoutMode,
	);
	let showSingboxGridListToggle = $derived(showSingboxListOption);
	let awgEffectiveViewMode = $derived(!showAwgViewModeSwitch ? 'compact' : awgViewMode);
	let awgRenderMode = $derived(resolveTunnelRenderMode(isAwgMobile, awgEffectiveViewMode));
	let singboxTunnelsRenderMode = $derived(
		resolveTunnelRenderMode(isAwgMobile, singboxTunnelsEffectiveLayout),
	);
	let singboxSubscriptionsRenderMode = $derived(
		resolveTunnelRenderMode(isAwgMobile, singboxSubscriptionsEffectiveLayout),
	);
	let awg3TunnelsEffectiveLayout = $derived<SingboxLayoutMode>(
		!showSingboxListOption && awg3TunnelsLayoutMode === 'list' ? 'compact' : awg3TunnelsLayoutMode,
	);
	let awg3TunnelsRenderMode = $derived(
		resolveTunnelRenderMode(isAwgMobile, awg3TunnelsEffectiveLayout),
	);
	let awgCardViewMode = $derived<'cards' | 'compact'>(
		awgEffectiveViewMode === 'cards' ? 'cards' : 'compact',
	);

	const showSingboxTunnelTabs = $derived(isSectionVisible($usageLevel, 'singboxTunnels'));
	const sbRouterSettings = singboxRouter.settings;
	const fircOwnsRouting = $derived(engineIsFirc($fircStatus, $sbRouterSettings?.routingEngine));
	const engines = $derived(
		tunnelEngineVisibility({
			fircSelected: fircOwnsRouting,
			singboxRunning: Boolean($singboxStatus.data?.running),
		}),
	);
	// AWG3-эндпоинты — outbound'ы sing-box: без установленного бинаря импорт,
	// удаление и переименование отклоняются бэкендом (Sync → sing-box check),
	// поэтому их не показываем и не предлагаем создать. Про
	// usage-level здесь речи нет: sing-box-секции скрыты уже на «Базовом», а
	// импортированные AWG3-эндпоинты остаются рабочими и там.
	const awg3Visible = $derived(engines.singbox && (singboxStatusLoading || singboxInstalled));

	function isAwgTunnelViewMode(value: string | null): value is AwgTunnelViewMode {
		return value === 'cards' || value === 'compact' || value === 'list';
	}

	let fircInitialLoadTriggered = false;
	$effect(() => {
		if (showSingboxTunnelTabs && !fircInitialLoadTriggered) {
			fircInitialLoadTriggered = true;
			void refreshFircStatus().catch(() => {});
		}
	});
	// Без sing-box вкладки «Туннели» и «Подписки» бесполезны, кроме случая,
	// когда там уже лежат сохранённые записи (или они ещё грузятся).
	const singboxTunnelsTabVisible = $derived(
		shouldShowSingboxListTab({
			showSingboxTabs: showSingboxTunnelTabs && engines.singbox,
			singboxInstalledOrLoading: awg3Visible,
			listLoading: singboxTunnelsInitialLoading,
			savedCount: singboxTunnelsList.length,
		}),
	);
	const subscriptionsTabVisible = $derived(
		shouldShowSingboxListTab({
			showSingboxTabs: showSingboxTunnelTabs && engines.singbox,
			singboxInstalledOrLoading: awg3Visible,
			listLoading: subscriptionsInitialLoading,
			savedCount: subscriptionsList.length,
		}),
	);
	const singboxMenuChildren = $derived(
		[
			singboxTunnelsTabVisible
				? { id: 'singbox', label: m.tunnels_tab_tunnels(), badge: singboxTunnelsList.length }
				: null,
			subscriptionsTabVisible
				? { id: 'subscriptions', label: m.tunnels_tab_subscriptions(), badge: subscriptionsList.length }
				: null,
			awg3Visible ? { id: 'awg3', label: 'WG endpoints', badge: awg3List.length } : null,
		].filter((c): c is { id: string; label: string; badge: number } => c !== null),
	);
	const singboxTabCluster = $derived(singboxMenuChildren.length > 0);
	const tunnelTabs = $derived(
		(
			[
				{ id: 'awg', label: 'AmneziaWG', badge: awgList.length + systemList.length },
				singboxTabCluster
					? {
							id: singboxMenuChildren[0].id,
							label: 'Sing-box',
							separatorBefore: true,
							children: singboxMenuChildren,
						}
					: null,
			] as ({
				id: string;
				label: string;
				badge?: number;
				separatorBefore?: boolean;
				children?: { id: string; label: string; badge?: number }[];
			} | null)[]
		).filter(
			(
				t,
			): t is {
				id: string;
				label: string;
				badge?: number;
				separatorBefore?: boolean;
				children?: { id: string; label: string; badge?: number }[];
			} => t !== null,
		),
	);

	function tunnelTabLeafIds(
		tab: (typeof tunnelTabs)[number],
	): string[] {
		return tab.children?.map((c) => c.id) ?? [tab.id];
	}

	// Auto-switch off sing-box tab if it becomes hidden (basic mode).
	$effect(() => {
		if (!tunnelTabs.some((t) => tunnelTabLeafIds(t).includes(activeTab))) {
			activeTab = 'awg';
		}
	});

	onMount(() => {
		const stored = localStorage.getItem(AWG_TUNNEL_VIEW_STORAGE_KEY);
		if (isAwgTunnelViewMode(stored)) {
			awgViewMode = stored;
		}
		awgViewModeReady = true;

		// Backward compatible migration:
		// if per-tab keys are missing, fall back to the old shared sing-box layout key.
		const legacyShared = localStorage.getItem(SINGBOX_LAYOUT_STORAGE_KEY);

		const sbTunnels = localStorage.getItem(SINGBOX_TUNNELS_LAYOUT_STORAGE_KEY) ?? legacyShared;
		const parsedTunnels = parseSingboxLayoutMode(sbTunnels);
		if (parsedTunnels) singboxTunnelsLayoutMode = parsedTunnels;
		singboxTunnelsLayoutReady = true;

		const sbSubscriptions =
			localStorage.getItem(SINGBOX_SUBSCRIPTIONS_LAYOUT_STORAGE_KEY) ?? legacyShared;
		const parsedSubscriptions = parseSingboxLayoutMode(sbSubscriptions);
		if (parsedSubscriptions) singboxSubscriptionsLayoutMode = parsedSubscriptions;
		singboxSubscriptionsLayoutReady = true;

		const awg3Stored = localStorage.getItem(AWG3_TUNNELS_LAYOUT_STORAGE_KEY) ?? legacyShared;
		const parsedAwg3 = parseSingboxLayoutMode(awg3Stored);
		if (parsedAwg3) awg3TunnelsLayoutMode = parsedAwg3;
		awg3TunnelsLayoutReady = true;
	});

	onMount(() => subscribeTunnelMobileLayout((mobile) => {
		isAwgMobile = mobile;
	}));

	$effect(() => {
		if (!awgViewModeReady) return;
		localStorage.setItem(AWG_TUNNEL_VIEW_STORAGE_KEY, awgViewMode);
	});

	// Память формы скелетона: фактическое число AWG-карточек прошлого визита.
	$effect(() => {
		if (awgList.length > 0) {
			tunnelsSkeletonCount.set(clampSkeletonCount(awgList.length, 3));
		}
	});

	$effect(() => {
		if (!singboxTunnelsLayoutReady) return;
		localStorage.setItem(SINGBOX_TUNNELS_LAYOUT_STORAGE_KEY, singboxTunnelsLayoutMode);
	});

	$effect(() => {
		if (!singboxSubscriptionsLayoutReady) return;
		localStorage.setItem(
			SINGBOX_SUBSCRIPTIONS_LAYOUT_STORAGE_KEY,
			singboxSubscriptionsLayoutMode,
		);
	});

	$effect(() => {
		if (!awg3TunnelsLayoutReady) return;
		localStorage.setItem(AWG3_TUNNELS_LAYOUT_STORAGE_KEY, awg3TunnelsLayoutMode);
	});

	let awgAutoConnectivityNonce = $state(0);
	let singboxAutoDelayCheckNonce = $state(0);
	let lastAutoCheckKey = '';
	let currentTunnelSurface = '';
	let tunnelSurfaceEntryNonce = $state(0);

	function activeAwgConnectivityIds(): string {
		return awgList
			.filter((t) =>
				t.enabled &&
				(t.status === 'running' || t.status === 'broken') &&
				(t.connectivityCheck?.method ?? 'http') !== 'disabled'
			)
			.map((t) => t.id)
			.sort()
			.join(',');
	}

	function activeSingboxDelayTags(): string {
		return singboxTunnelsList
			.filter((t) => t.running === true)
			.map((t) => t.tag)
			.sort()
			.join(',');
	}

	function activeSubscriptionDelayTags(): string {
		return subscriptionsActiveCards
			.map((card) => card.activeMember.tag)
			.filter(Boolean)
			.sort()
			.join(',');
	}

	// AWG3-эндпоинты — обычные sing-box outbound'ы без on/off: все они пробуемы.
	function activeAwg3DelayTags(): string {
		return awg3List
			.map((t) => t.tag)
			.sort()
			.join(',');
	}

	$effect(() => {
		const surface = $page.url.pathname === '/' ? activeTab : 'outside';
		if (surface === currentTunnelSurface) return;
		currentTunnelSurface = surface;
		tunnelSurfaceEntryNonce += 1;
	});

	$effect(() => {
		const path = $page.url.pathname;
		const tab = activeTab;
		const entry = tunnelSurfaceEntryNonce;
		if (path !== '/' || tab !== 'awg' || loading) return;

		const ids = activeAwgConnectivityIds();
		if (!ids) return;

		const key = `awg:${entry}:${ids}`;
		if (key === lastAutoCheckKey) return;
		lastAutoCheckKey = key;
		awgAutoConnectivityNonce += 1;
	});

	// Только в табличном рендере не рендерятся TunnelCard — там срабатывает autoConnectivity.
	// Иначе connectivityMap не заполняется и подстрока статуса залипает на «Проверка…».
	// В list-card (мобильный «список») карточки сами
	// проверяются по тому же nonce — дублировать запросы со страницы нельзя.
	$effect(() => {
		const mode = awgRenderMode;
		const nonce = awgAutoConnectivityNonce;
		if (mode !== 'table' || loading || nonce <= 0) return;

		const targets = untrack(() =>
			awgList.filter(
				(t) =>
					t.enabled &&
					(t.status === 'running' || t.status === 'broken') &&
					(t.connectivityCheck?.method ?? 'http') !== 'disabled',
			),
		);
		if (targets.length === 0) return;

		const timers: ReturnType<typeof setTimeout>[] = [];
		for (let i = 0; i < targets.length; i++) {
			const id = targets[i].id;
			timers.push(
				setTimeout(() => {
					void api
						.checkConnectivity(id)
						.then((result) => {
							tunnels.updateConnectivity(id, result.connected, result.latency ?? null);
						})
						.catch(() => {
							tunnels.updateConnectivity(id, false, null);
						});
				}, i * 180),
			);
		}
		return () => {
			for (const t of timers) clearTimeout(t);
		};
	});

	$effect(() => {
		const path = $page.url.pathname;
		const tab = activeTab;
		const entry = tunnelSurfaceEntryNonce;
		if (path !== '/') return;

		if (tab !== 'singbox' && tab !== 'subscriptions' && tab !== 'awg3') return;

		const tags = tab === 'singbox'
			? activeSingboxDelayTags()
			: tab === 'awg3'
				? activeAwg3DelayTags()
				: activeSubscriptionDelayTags();
		if (!tags) return;

		const key = `${tab}:${entry}:${tags}`;
		if (key === lastAutoCheckKey) return;
		lastAutoCheckKey = key;
		singboxAutoDelayCheckNonce += 1;
	});

	// External tunnels
	let adoptDialogOpen = $state(false);
	let adoptingInterface = $state('');
	let confirmExternalDelete = $state<{
		interfaceName: string;
		label: string;
		live: boolean;
		conflictsWith: string;
		address: string;
	} | null>(null);
	let confirmExternalDeleteBusy = $state(false);
	let adoptError = $state('');
	let adoptLoading = $state(false);

	function handleAdoptClick(interfaceName: string): void {
		adoptingInterface = interfaceName;
		adoptDialogOpen = true;
	}

	// Удаление чужого интерфейса необратимо и уносит вместе с ним адреса,
	// маршруты и permit'ы в политиках, поэтому спрашиваем подтверждение и
	// называем в нём описание — по нему пользователь и опознаёт интерфейс.
	function handleExternalDelete(interfaceName: string): void {
		const ext = externalList.find((t) => t.interfaceName === interfaceName);
		confirmExternalDelete = {
			interfaceName,
			label: ext?.description ? ` «${ext.description}»` : '',
			// Живой чужой туннель — отдельная строка предупреждения: снос оборвёт работающее.
			live: !!ext && externalActive(ext),
			conflictsWith: ext?.conflictsWith ?? '',
			address: ext?.addresses?.[0] ?? '',
		};
	}

	async function handleForeignUnmark(interfaceName: string): Promise<void> {
		try {
			await api.unmarkForeignIface(interfaceName);
			notifications.success(m.tunnels_unmark_done({ name: interfaceName }));
			await tunnels.refetch();
		} catch (e) {
			notifications.error(m.tunnels_unmark_failed({ name: interfaceName, error: e instanceof Error ? e.message : String(e) }));
		}
	}

	async function confirmExternalDeleteNow(): Promise<void> {
		const target = confirmExternalDelete;
		if (!target) return;
		confirmExternalDeleteBusy = true;
		try {
			await api.deleteOrphanIface(target.interfaceName);
			notifications.success(m.tunnels_iface_deleted({ name: target.interfaceName }));
			confirmExternalDelete = null;
			await tunnels.refetch();
		} catch (e) {
			notifications.error(
				m.tunnels_iface_delete_failed({ name: target.interfaceName, error: e instanceof Error ? e.message : String(e) }),
			);
		} finally {
			confirmExternalDeleteBusy = false;
		}
	}

	async function handleAdopt(data: { content: string; name: string }): Promise<void> {
		adoptLoading = true;
		adoptError = '';
		try {
			const adopted = await tunnels.adoptExternal(adoptingInterface, data.content, data.name);
			if (adopted.warnings?.length) {
				adopted.warnings.forEach(w => notifications.warning(w));
			}
			notifications.success(m.tunnel_edit_imported());
			adoptDialogOpen = false;
		} catch (e) {
			adoptError = e instanceof Error ? e.message : m.tunnels_adopt_failed();
		} finally {
			adoptLoading = false;
		}
	}

	// Empty state: inline drag-and-drop import
	let dragOver = $state(false);
	let importing = $state(false);

	let exporting = $state(false);

	async function handleExportAll() {
		exporting = true;
		try {
			const blob = await api.exportAllTunnels();
			const { downloadBlob } = await import('$lib/utils/download');
			downloadBlob(blob, 'awg-tunnels.zip');
		} catch (e) {
			notifications.error(m.tunnels_export_failed());
		} finally {
			exporting = false;
		}
	}

	function handleDrop(event: DragEvent) {
		event.preventDefault();
		dragOver = false;
		if (event.dataTransfer?.files?.[0]) {
			readAndImport(event.dataTransfer.files[0]);
		}
	}

	function handleDragOver(event: DragEvent) {
		event.preventDefault();
		dragOver = true;
	}

	function handleDragLeave() {
		dragOver = false;
	}

	let selectedBackend = $state<'nativewg' | 'kernel'>('nativewg');

	let nativewgHint = $derived(
		sysInfo !== null && !sysInfo.backendAvailability?.nativewg
			? nativewgUnavailableHint(sysInfo.nativewgReason)
			: ''
	);

	// Auto-select backend based on availability
	$effect(() => {
		if (sysInfo?.backendAvailability && !sysInfo.backendAvailability.nativewg && sysInfo.backendAvailability.kernel) {
			selectedBackend = 'kernel';
		}
	});

	let fileInput = $state<HTMLInputElement>();

	function handleFileSelect(event: Event) {
		const input = event.target as HTMLInputElement;
		if (input.files?.[0]) {
			readAndImport(input.files[0]);
		}
	}

	function readAndImport(file: File) {
		const reader = new FileReader();
		reader.onload = async (e) => {
			const content = e.target?.result as string;
			if (!content?.trim()) return;
			importing = true;
			try {
				const name = file.name.replace(/\.conf$/i, '');
				const tunnel = await tunnels.importConfig({ content, name, backend: selectedBackend });
				if (tunnel.warnings?.length) {
					tunnel.warnings.forEach(w => notifications.warning(w));
				}
				notifications.success(m.tunnels_imported());
				goto(`/tunnels/${tunnel.id}`);
			} catch (err) {
				notifications.error(err instanceof Error ? err.message : m.tunnel_edit_import_error());
			} finally {
				importing = false;
			}
		};
		reader.readAsText(file);
	}

	// Terminal status line
	let statusLine = $derived.by(() => {
		if (!sysInfo) return '';
		const count = awgList.length;
		return `${sysInfo.version}  ·  ${sysInfo.goArch}  ·  ${count} ${m.tunnels_unit_tunnels({ count })}`;
	});

	let visibleSystemList = $derived(
		systemList.filter((st) =>
			!awgList.some((mt) =>
				(mt.ndmsName && mt.ndmsName === st.id) ||
				(mt.interfaceName && mt.interfaceName === st.id)
			)
		),
	);

	function showManagedPing(
		tunnel: TunnelListItem,
		connectivity: { connected: boolean; latency: number | null } | undefined,
	): boolean {
		return awgListShowsPingButton(tunnel, connectivity);
	}

	function latestRate(id: string): { rx: number; tx: number } {
		void trafficTick;
		const rates = getTrafficRates(id);
		return {
			rx: rates.rx.length > 0 ? rates.rx[rates.rx.length - 1] : 0,
			tx: rates.tx.length > 0 ? rates.tx[rates.tx.length - 1] : 0,
		};
	}

	function sparklineSeries(id: string): { rx: number[]; tx: number[] } {
		void trafficTick;
		return getTrafficSparklineSeries(id, 28);
	}

	// #576: окно истории для «Пиковой скорости» — те же точки, что рисует
	// график карточки, а не только последний сэмпл.
	function windowRates(id: string): { rx: number[]; tx: number[] } {
		void trafficTick;
		return getTrafficRates(id);
	}

	let awgSummaryTotal = $derived(awgList.length + visibleSystemList.length + externalList.length);
	let awgSummaryActive = $derived(
		awgList.filter((t) => isManagedTunnelOn(t)).length +
		visibleSystemList.filter((t) => t.status === 'up').length +
		externalList.filter((t) => !!t.lastHandshake).length,
	);

	let awgSummaryPeak = $derived(computeAwgSummaryPeak(awgList, visibleSystemList, windowRates));

	let awgSummaryRx = $derived(
		awgList.reduce((sum, tunnel) => sum + (tunnel.rxBytes ?? 0), 0) +
		visibleSystemList.reduce((sum, tunnel) => sum + (tunnel.peer?.rxBytes ?? 0), 0) +
		externalList.reduce((sum, tunnel) => sum + tunnel.rxBytes, 0),
	);

	let awgSummaryTx = $derived(
		awgList.reduce((sum, tunnel) => sum + (tunnel.txBytes ?? 0), 0) +
		visibleSystemList.reduce((sum, tunnel) => sum + (tunnel.peer?.txBytes ?? 0), 0) +
		externalList.reduce((sum, tunnel) => sum + tunnel.txBytes, 0),
	);

	let awgTrafficLeader = $derived(computeAwgTrafficLeader(awgList, visibleSystemList, externalList));

	function handleAwgSortChange(key: AwgTunnelSortKey): void {
		awgTunnelTableSort.toggleSort(key);
	}

	function handleSingboxTunnelSortChange(key: SingboxTunnelSortKey): void {
		singboxTunnelTableSort.toggleSort(key);
	}

	function handleSubscriptionSortChange(key: SubscriptionSortKey): void {
		singboxSubscriptionTableSort.toggleSort(key);
	}

	let sortedFilteredAwgList = $derived(
		sortFilterAwgList(awgList, awgListSearchQuery, $awgTunnelTableSort.sortBy, $awgTunnelTableSort.sortAsc),
	);

	let sortedFilteredSystemList = $derived(
		sortFilterSystemList(visibleSystemList, awgListSearchQuery, $awgTunnelTableSort.sortBy, $awgTunnelTableSort.sortAsc),
	);

	let sortedFilteredExternalList = $derived(
		sortFilterExternalList(externalList, awgListSearchQuery, $awgTunnelTableSort.sortBy, $awgTunnelTableSort.sortAsc),
	);

	let singboxTunnelDelayValue = $derived(buildSingboxDelayMap(singboxTunnelsList, $singboxDelayHistory));

	let sortedFilteredSingboxTunnels = $derived(
		sortFilterSingboxTunnels(
			singboxTunnelsList,
			singboxTunnelsSearchQuery,
			$singboxTunnelTableSort.sortBy,
			$singboxTunnelTableSort.sortAsc,
			() => singboxTunnelDelayValue,
			() => $singboxTraffic,
		),
	);

	let sortedFilteredSubscriptionsActiveCards = $derived(
		sortFilterSubscriptionsActiveCards(
			subscriptionsActiveCards,
			singboxSubscriptionsSearchQuery,
			$singboxSubscriptionTableSort.sortBy,
			$singboxSubscriptionTableSort.sortAsc,
			() => $singboxTraffic,
			() => $singboxDelayHistory,
		),
	);

	let sortedFilteredSubscriptionsListRows = $derived(
		sortFilterSubscriptionsListRows(
			subscriptionsListRows,
			singboxSubscriptionsSearchQuery,
			$singboxSubscriptionTableSort.sortBy,
			$singboxSubscriptionTableSort.sortAsc,
			liveActives,
			() => $singboxTraffic,
			() => $singboxDelayHistory,
		),
	);

	let awgSourceRowCount = $derived(awgList.length + visibleSystemList.length + externalList.length);
	let singboxTunnelsSourceRowCount = $derived(singboxTunnelsList.length);
	let singboxSubscriptionsSourceRowCount = $derived(
		subscriptionsActiveCards.length + subscriptionsListRows.length,
	);
	let awgFilteredRowsCount = $derived(
		sortedFilteredAwgList.length + sortedFilteredSystemList.length + sortedFilteredExternalList.length,
	);
	let singboxTunnelsFilteredRowsCount = $derived(sortedFilteredSingboxTunnels.length);
	let singboxSubscriptionsFilteredRowsCount = $derived(
		sortedFilteredSubscriptionsActiveCards.length + sortedFilteredSubscriptionsListRows.length,
	);
	let awgSearchEmpty = $derived(
		awgListSearchQuery.trim() !== '' &&
			awgFilteredRowsCount === 0,
	);
	let singboxTunnelsSearchEmpty = $derived(
		singboxTunnelsSearchQuery.trim() !== '' &&
			singboxTunnelsFilteredRowsCount === 0,
	);
	let singboxSubscriptionsSearchEmpty = $derived(
		singboxSubscriptionsSearchQuery.trim() !== '' &&
			singboxSubscriptionsFilteredRowsCount === 0,
	);

	// Live-контекст AWG-вкладки: геттеры замыкают $state/$derived страницы,
	// сеттеры мутируют её состояние (см. awgTabContext.ts).
	const awgTabCtx: AwgTabContext = {
		get awgList() { return awgList; },
		get systemList() { return systemList; },
		get visibleSystemList() { return visibleSystemList; },
		get externalList() { return externalList; },
		get sortedFilteredAwgList() { return sortedFilteredAwgList; },
		get sortedFilteredSystemList() { return sortedFilteredSystemList; },
		get sortedFilteredExternalList() { return sortedFilteredExternalList; },
		get awgConnectivityMap() { return awgConnectivityMap; },
		get statusLine() { return statusLine; },
		get sysInfo() { return sysInfo; },
		get awgSummaryActive() { return awgSummaryActive; },
		get awgSummaryPeak() { return awgSummaryPeak; },
		get awgSummaryRx() { return awgSummaryRx; },
		get awgSummaryTx() { return awgSummaryTx; },
		get awgSummaryTotal() { return awgSummaryTotal; },
		get awgTrafficLeader() { return awgTrafficLeader; },
		get nativewgHint() { return nativewgHint; },
		get awgSearchEmpty() { return awgSearchEmpty; },
		get awgSourceRowCount() { return awgSourceRowCount; },
		get showAwgViewModeSwitch() { return showAwgViewModeSwitch; },
		get effectiveAwgCardViewMode() { return awgCardViewMode; },
		get effectiveAwgEffectiveViewMode() { return awgEffectiveViewMode; },
		get effectiveAwgRenderMode() { return awgRenderMode; },
		get awgAutoConnectivityNonce() { return awgAutoConnectivityNonce; },
		get deleteLoading() { return deleteLoading; },
		get dragOver() { return dragOver; },
		get exporting() { return exporting; },
		get importing() { return importing; },
		get pingChecking() { return pingChecking; },
		get toggleLoading() { return toggleLoading; },
		get adoptDialogOpen() { return adoptDialogOpen; },
		set adoptDialogOpen(v) { adoptDialogOpen = v; },
		get adoptingInterface() { return adoptingInterface; },
		set adoptingInterface(v) { adoptingInterface = v; },
		get awgListSearchQuery() { return awgListSearchQuery; },
		set awgListSearchQuery(v) { awgListSearchQuery = v; },
		get awgViewMode() { return awgViewMode; },
		set awgViewMode(v) { awgViewMode = v; },
		get selectedBackend() { return selectedBackend; },
		set selectedBackend(v) { selectedBackend = v; },
		get fileInput() { return fileInput; },
		set fileInput(v) { fileInput = v; },
		endpointHost, endpointPort, endpointVisible, toggleEndpointVisible, externalStatusLabel, externalStatusVariant, systemStatusLabel, systemStatusVariant, isManagedTunnelOn, managedRouteMeta, showManagedPing, latestRate, sparklineSeries, handleAdoptClick, handleExternalDelete, handleForeignUnmark, handleAwgSortChange, handleDragLeave, handleDragOver, handleDrop, handleFileSelect, openAwgDiagnostics, openConnectivitySettings, openDetail, requestDelete, handleLockClick, markAsServer, handleToggleOnOff, checkPing, handleExportAll,
	};

	// Live-контекст модалок страницы (см. tunnelPageModalsContext.ts).
	const pageModalsCtx: TunnelPageModalsContext = {
		get confirmExternalDelete() { return confirmExternalDelete; },
		set confirmExternalDelete(v) { confirmExternalDelete = v; },
		get confirmExternalDeleteBusy() { return confirmExternalDeleteBusy; },
		confirmExternalDeleteNow,
		get awgList() { return awgList; },
		get systemList() { return systemList; },
		get singboxTunnelsList() { return singboxTunnelsList; },
		get subscriptionsActiveCards() { return subscriptionsActiveCards; },
		get subscriptionsListRows() { return subscriptionsListRows; },
		get liveActives() { return liveActives; },
		get pendingSubscriptionLabel() { return pendingSubscriptionLabel; },
		get adoptDialogOpen() { return adoptDialogOpen; },
		set adoptDialogOpen(v) { adoptDialogOpen = v; },
		get adoptError() { return adoptError; },
		set adoptError(v) { adoptError = v; },
		get adoptLoading() { return adoptLoading; },
		set adoptLoading(v) { adoptLoading = v; },
		get adoptingInterface() { return adoptingInterface; },
		get deleteConfirmId() { return deleteConfirmId; },
		set deleteConfirmId(v) { deleteConfirmId = v; },
		get unlockConfirmId() { return unlockConfirmId; },
		set unlockConfirmId(v) { unlockConfirmId = v; },
		get referencedDetails() { return referencedDetails; },
		set referencedDetails(v) { referencedDetails = v; },
		get referencedTunnelName() { return referencedTunnelName; },
		set referencedTunnelName(v) { referencedTunnelName = v; },
		get createModalOpen() { return createModalOpen; },
		set createModalOpen(v) { createModalOpen = v; },
		get wizardPreselect() { return wizardPreselect; },
		openAwg3Import,
		get awg3Visible() { return awg3Visible; },
		get pendingSubscriptionDelete() { return pendingSubscriptionDelete; },
		set pendingSubscriptionDelete(v) { pendingSubscriptionDelete = v; },
		get deletingSubscription() { return deletingSubscription; },
		get detailId() { return detailId; },
		get singboxDetailTag() { return singboxDetailTag; },
		get awgDiagnosticsTarget() { return awgDiagnosticsTarget; },
		get connectivitySettingsTunnel() { return connectivitySettingsTunnel; },
		get connectivitySettingsOpen() { return connectivitySettingsOpen; },
		set connectivitySettingsOpen(v) { connectivitySettingsOpen = v; },
		handleAdopt, handleDelete, confirmUnlock, confirmSubscriptionDelete, closeDetail, closeSingboxDetail, closeAwgDiagnostics, closeConnectivitySettings,
	};
</script>

<svelte:head>
	<title>{m.tunnels_page_title()}</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.tunnels_page_heading()} />
	<WelcomeBanner />
	{#if loading}
		<div aria-hidden="true">
			<!-- полоса на месте Tabs -->
			<div class="skeleton" style="height: 2rem; width: 260px; margin-bottom: 14px;"></div>
			{#if awgViewMode === 'list' && !isAwgMobile}
				<!-- desktop-таблица: строки-полоски (mobile list рендерится карточками — ветка ниже) -->
				<div class="skel-table">
					{#each Array.from({ length: $tunnelsSkeletonCount }) as _, i (i)}
						<div class="skel-row">
							{#each ['28%', '18%', '14%', '12%', '10%'] as w, ci (ci)}
								<span class="skeleton" style="height: 0.75rem; width: {w}"></span>
							{/each}
						</div>
					{/each}
				</div>
			{:else}
				<div
					class="tunnel-grid"
					class:tunnel-grid--dense={awgViewMode === 'cards'}
					class:tunnel-grid--compact={awgViewMode === 'compact'}
				>
					{#each Array.from({ length: $tunnelsSkeletonCount }) as _, i (i)}
						<TunnelCardSkeleton compact={awgViewMode === 'compact'} />
					{/each}
				</div>
			{/if}
		</div>
	{:else if tunnelSnap.status === 'error' && !tunnelSnap.data}
		<EmptyState
			title={m.tunnels_load_error_title()}
			description={tunnelSnap.error ?? m.tunnels_load_error_desc()}
		/>
	{:else}
		<Tabs
			tabs={tunnelTabs}
			active={activeTab}
			onchange={(id) => (activeTab = id as TunnelTab)}
			urlParam="tab"
			persistKey="dashboard-tunnels"
			memoryReady={$settings !== null && $systemInfoStore.lastFetchedAt > 0}
			defaultTab="awg"
		/>

		{#if activeTab === 'awg'}
			<AwgTunnelsTabSection ctx={awgTabCtx} />
		{/if}

		{#if activeTab === 'singbox'}
			<SingboxTunnelsTabSection
				{singboxTunnelsList}
				{sortedFilteredSingboxTunnels}
				{singboxTunnelListStats}
				{singboxTunnelsSourceRowCount}
				{singboxTunnelsSearchEmpty}
				{singboxAutoDelayCheckNonce}
				{showSingboxGridListToggle}
				effectiveSingboxTunnelsEffectiveLayout={singboxTunnelsEffectiveLayout}
				effectiveSingboxTunnelsRenderMode={singboxTunnelsRenderMode}
				{subscriptionsActiveCards}
				bind:singboxTunnelsSearchQuery
				bind:singboxTunnelsLayoutMode
				{handleSingboxTunnelSortChange}
				{openSingboxDetail}
				{openWizard}
				openAwg3Import={awg3Visible ? openAwg3Import : undefined}
			/>
		{/if}

		{#if activeTab === 'subscriptions'}
			<SubscriptionsTabSection
				{loading}
				{subscriptionsInitialLoading}
				{subscriptionsFetchFailed}
				subscriptionsError={subscriptionsState.error ?? null}
				{subscriptionsList}
				{subscriptionsActiveCards}
				{sortedFilteredSubscriptionsActiveCards}
				{sortedFilteredSubscriptionsListRows}
				{singboxSubscriptionsTrafficStats}
				{singboxSubscriptionsSourceRowCount}
				{singboxSubscriptionsSearchEmpty}
				{singboxInstalled}
				{singboxStatusLoading}
				{singboxAutoDelayCheckNonce}
				{showSingboxGridListToggle}
				effectiveSingboxSubscriptionsEffectiveLayout={singboxSubscriptionsEffectiveLayout}
				effectiveSingboxSubscriptionsRenderMode={singboxSubscriptionsRenderMode}
				{liveActives}
				bind:singboxSubscriptionsSearchQuery
				bind:singboxSubscriptionsLayoutMode
				{handleSubscriptionSortChange}
				{openSingboxDetail}
				{openWizard}
				{requestSubscriptionDelete}
			/>
		{/if}

		{#if activeTab === 'awg3'}
			<Awg3TunnelsSection
				tunnels={awg3List}
				renderMode={awg3TunnelsRenderMode}
				layout={awg3TunnelsEffectiveLayout}
				showGridListToggle={showSingboxGridListToggle}
				autoDelayCheckNonce={singboxAutoDelayCheckNonce}
				onImport={openAwg3Import}
				bind:searchQuery={awg3TunnelsSearchQuery}
				bind:layoutMode={awg3TunnelsLayoutMode}
			/>
		{/if}
	{/if}
</PageContainer>

<TunnelPageModals ctx={pageModalsCtx} />

{#if awg3Visible}
	<!-- Импорт AWG3: из меню «Создать», empty-state и вкладки WG endpoints. -->
	<Awg3ImportModal
		open={awg3ImportOpen}
		onclose={() => (awg3ImportOpen = false)}
		onimported={() => void awg3Tunnels.refetch()}
	/>
{/if}

{#if showUnsupportedBlock}
	<div class="unsupported-overlay">
		<div class="unsupported-card">
			<div class="unsupported-icon">
				<TriangleAlert size={48} strokeWidth={1.5} aria-hidden="true" />
			</div>
			<h2 class="unsupported-title">{m.tunnels_unsupported_title()}</h2>
			<p class="unsupported-text">
				{m.tunnels_unsupported_model_lead()} <strong>{sysInfo?.kernelModuleModel || m.tunnels_unsupported_model_unknown()}</strong> {m.tunnels_unsupported_model_tail()}
			</p>
			<div class="unsupported-actions">
				<a href="https://t.me/awgmanager" target="_blank" rel="noopener" class="unsupported-link unsupported-link-primary">
					{m.tunnels_unsupported_contact()}
				</a>
				<a href="https://gitlab.com/AmneziaVPN/amneziawg/amneziawg-linux-kernel-module" target="_blank" rel="noopener" class="unsupported-link">
					{m.tunnels_unsupported_manual()}
				</a>
			</div>
		</div>
	</div>
{/if}

<style>
	/* "Kernel module unavailable" full-screen overlay — page-specific */
	.unsupported-overlay {
		position: fixed;
		inset: 0;
		z-index: var(--z-full-overlay);
		background: rgba(0, 0, 0, 0.85);
		display: flex;
		align-items: center;
		justify-content: center;
		padding: 1rem;
	}

	.unsupported-card {
		background: var(--color-bg-primary);
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		padding: 2rem;
		max-width: 420px;
		width: 100%;
		text-align: center;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 1rem;
	}

	.unsupported-icon {
		color: var(--color-warning);
	}

	.unsupported-title {
		font-size: 1.25rem;
		font-weight: 600;
		margin: 0;
	}

	.unsupported-text {
		font-size: 0.875rem;
		color: var(--color-text-secondary);
		line-height: 1.6;
		margin: 0;
	}

	.unsupported-text strong {
		color: var(--color-text-primary);
	}

	.unsupported-actions {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
		width: 100%;
		margin-top: 0.5rem;
	}

	.unsupported-link {
		display: block;
		padding: 0.625rem 1rem;
		border-radius: var(--radius-sm);
		font-size: 0.875rem;
		font-weight: 500;
		text-decoration: none;
		text-align: center;
		transition: opacity var(--t-fast) ease;
		border: 1px solid var(--color-border);
		color: var(--color-text-secondary);
		background: var(--color-bg-secondary);
	}

	.unsupported-link:hover {
		opacity: 0.85;
	}

	.unsupported-link-primary {
		background: var(--color-accent);
		color: #fff;
		border-color: var(--color-accent);
	}

	.skel-table {
		display: flex;
		flex-direction: column;
		gap: 12px;
		padding: 8px 4px;
	}
	.skel-row {
		display: flex;
		gap: 16px;
		align-items: center;
	}
</style>
