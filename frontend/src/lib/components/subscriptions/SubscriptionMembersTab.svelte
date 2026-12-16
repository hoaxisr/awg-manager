<script lang="ts">
	import { m } from '$lib/i18n';
	import { isAutoSelectMode, subscriptionModeHint, subscriptionModeLabel } from '$lib/utils/subscriptionMode';
	import { onDestroy, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import type { Subscription, SubscriptionMember } from '$lib/types';
	import { Ban, CheckLine, PanelBottomClose, RefreshCcw } from 'lucide-svelte';
	import { api } from '$lib/api/client';
	import { MAX_SUBSCRIPTION_INFO_ITEMS } from '$lib/constants/subscription';
	import { Button, Modal, Stat, StatStrip } from '$lib/components/ui';
	import { runWithConcurrency } from '$lib/utils/runWithConcurrency';
	import { singboxDelayHistory, singboxTunnels, triggerDelayCheck } from '$lib/stores/singbox';
	import { subscriptionMembersTableSort } from '$lib/stores/tunnelTableSort';
	import { bandwidthCheck, bandwidthKbps, bandwidthSupported, checkBandwidth, stopBandwidthChecks } from '$lib/stores/memberBandwidth.svelte';
	import { notifications } from '$lib/stores/notifications';
	import { translateKnownError, groupLinkImportErrors } from '$lib/utils/linkImportError';
	import { showOutboundReferencedError } from '$lib/utils/outboundReferenced';
	import SubscriptionMemberList from './SubscriptionMemberList.svelte';
	import { extractMemberProtocols, filterAndSortMembers } from './memberSelectors';
	import type { SingboxLayoutMode } from '$lib/constants/singboxLayout';
	import CreateIcon from '$lib/components/ui/icons/CreateIcon.svelte';
	import { formatHostPort } from '$lib/utils/endpoint';

	interface Props {
		subscription: Subscription;
		onUpdated: () => void;
		onActiveMemberChanged?: (memberTag: string) => void;
		autoDelayCheckNonce?: number;
		liveActiveMember?: string | null;
		layout?: SingboxLayoutMode;
	}
	let {
		subscription,
		onUpdated,
		onActiveMemberChanged,
		autoDelayCheckNonce = 0,
		liveActiveMember = null,
		layout = 'compact',
	}: Props = $props();

	let refreshing = $state(false);
	let switching = $state<string | null>(null);
	let lastError = $state('');
	let batchTesting = $state(false);
	let batchProgress = $state({ done: 0, total: 0 });
	let lastAutoDelayCheckNonce = 0;
	let confirmClearOrphans = $state(false);
	let clearingOrphans = $state(false);
	let addOpen = $state(false);
	let addLink = $state('');
	let adding = $state(false);
	let addError = $state('');
	let removingTag = $state<string | null>(null);
	let pendingRemove = $state<SubscriptionMember | null>(null);
	let pendingExclude = $state<SubscriptionMember | null>(null);
	let movingToInfo = $state<string | null>(null);
	let removingInfoId = $state<string | null>(null);
	let selectMode = $state(false);
	let selected = $state<Set<string>>(new Set());
	let excluding = $state(false);
	let confirmExcludeSelected = $state(false);
	let creatingTunnelTag = $state<string | null>(null);
	let searchQuery = $state('');
	let excludedProtocols = $state<Set<string>>(new Set());

	let lastSubId = untrack(() => subscription.id);
	$effect(() => {
		if (subscription.id !== lastSubId) {
			lastSubId = subscription.id;
			searchQuery = '';
			excludedProtocols = new Set();
		}
	});

	const infoItems = $derived(subscription.infoItems ?? []);
	const rejectedMembers = $derived(subscription.rejectedMembers ?? []);
	const filteredMembers = $derived(subscription.filteredMembers ?? []);
	const isUrlSub = $derived(!subscription.isInline);
	// Скрытые фильтром — свёрнутый read-only блок (вернуть сервер можно
	// только изменив фильтр в настройках).
	let filteredOpen = $state(false);

	async function removeInfoItem(itemId: string): Promise<void> {
		if (!itemId || removingInfoId) return;
		removingInfoId = itemId;
		lastError = '';
		try {
			await api.removeSubscriptionInfoItem(subscription.id, itemId);
			onUpdated();
		} catch (e) {
			lastError = e instanceof Error ? e.message : m.subscriptions_members_remove_info_failed();
		} finally {
			removingInfoId = null;
		}
	}

	async function moveRejectedToInfo(memberTag: string): Promise<void> {
		if (!memberTag || movingToInfo) return;
		movingToInfo = memberTag;
		lastError = '';
		try {
			await api.moveSubscriptionRejectedToInfo(subscription.id, memberTag);
			onUpdated();
		} catch (e) {
			lastError = e instanceof Error ? e.message : m.subscriptions_members_move_info_failed();
		} finally {
			movingToInfo = null;
		}
	}

	async function addMember(): Promise<void> {
		const link = addLink.trim();
		if (!link || adding) return;
		adding = true;
		addError = '';
		try {
			await api.addSubscriptionMember(subscription.id, link);
			addLink = '';
			addOpen = false;
			onUpdated();
		} catch (e) {
			addError = e instanceof Error ? e.message : m.subscriptions_members_add_failed();
		} finally {
			adding = false;
		}
	}

	function requestRemove(member: SubscriptionMember): void {
		pendingRemove = member;
	}

	async function confirmRemove(): Promise<void> {
		if (!pendingRemove || removingTag) return;
		const tag = pendingRemove.tag;
		removingTag = tag;
		lastError = '';
		try {
			const updated = await api.removeSubscriptionMember(subscription.id, tag);
			pendingRemove = null;
			if (updated === null) {
				goto('/tunnels?tab=subscriptions');
				return;
			}
			onUpdated();
		} catch (e) {
			const name = subscription.label || subscription.selectorTag || subscription.id;
			if (showOutboundReferencedError(e, name, m.tunnels_entity_subscription())) {
				pendingRemove = null;
				return;
			}
			lastError = e instanceof Error ? e.message : m.subscriptions_members_delete_failed();
		} finally {
			removingTag = null;
		}
	}

	// Derive member list from members[] when available; fall back to stubs
	// built from memberTags[] for subscriptions persisted before this change.
	const memberList = $derived<SubscriptionMember[]>(
		subscription.members && subscription.members.length > 0
			? subscription.members
			: subscription.memberTags.map((tag) => ({
					tag,
					protocol: '?',
					server: tag,
					port: 0,
			  })),
	);

	const membersListStats = $derived.by(() => {
		let delaySum = 0;
		let delayN = 0;
		let minLatest = Infinity;
		let bestDelayServer = '—';
		let bestDelayProtocol = '';
		const histMap = $singboxDelayHistory;
		for (const member of memberList) {
			const h = histMap.get(member.tag) ?? [];
			const last = h.length > 0 ? h[h.length - 1] : 0;
			if (typeof last === 'number' && last > 0) {
				delaySum += last;
				delayN++;
				if (last < minLatest) {
					minLatest = last;
					bestDelayServer = member.label || member.server || member.tag;
					bestDelayProtocol = member.protocol || '';
				}
			}
		}
		return {
			count: memberList.length,
			avgDelayMs: delayN > 0 ? Math.round(delaySum / delayN) : null,
			minDelayMs: minLatest === Infinity ? null : Math.round(minLatest),
			bestDelayServer,
			bestDelayProtocol,
		};
	});

	const modeLabel = $derived(subscriptionModeLabel(subscription.mode));
	const modeHint = $derived(subscriptionModeHint(subscription.mode));

	// For urltest mode, liveActiveMember reflects the auto-selected member as reported
	// by the running Clash API (polled every 5s by the parent page). For selector mode
	// this is always null, so we fall back to the persisted activeMember.
	const effectiveActiveMember = $derived(liveActiveMember || subscription.activeMember);

	const availableProtocols = $derived(extractMemberProtocols(memberList));
	const visibleMembers = $derived(
		filterAndSortMembers(memberList, {
			searchQuery,
			excludedProtocols,
			sortBy: $subscriptionMembersTableSort.sortBy,
			asc: $subscriptionMembersTableSort.sortAsc,
			activeMember: effectiveActiveMember,
			getDelayHistory: () => $singboxDelayHistory,
			getSpeed: bandwidthKbps,
		}),
	);

	// Выбор считается по видимому списку: скрытое фильтром не должно уйти в
	// исключение вслепую.
	const selectedVisible = $derived(
		new Set(visibleMembers.filter((member) => selected.has(member.tag)).map((member) => member.tag)),
	);

	function toggleProtocol(protocol: string): void {
		const next = new Set(excludedProtocols);
		if (next.has(protocol)) next.delete(protocol);
		else next.add(protocol);
		excludedProtocols = next;
	}

	function selectAllProtocols(): void {
		excludedProtocols = new Set();
	}

	function clearAllProtocols(): void {
		excludedProtocols = new Set(availableProtocols.map((item) => item.protocol));
	}

	function resetFilters(): void {
		searchQuery = '';
		excludedProtocols = new Set();
	}

	async function refresh(): Promise<void> {
		refreshing = true;
		lastError = '';
		const beforeInfo = infoItems.length;
		const beforeRejected = rejectedMembers.length;
		try {
			const result = await api.refreshSubscription(subscription.id);
			// skippedOther здесь НЕТ намеренно: неподдерживаемый протокол бэкенд
			// считает и в счётчике, и в ошибках разбора (vlink: clash.go,
			// singbox.go, vlink.go — везде одинаково), поэтому он показывается
			// ниже, с названием протокола. Дубликаты и vmess записей в ошибках
			// не порождают — эти два счётчика и остаются здесь.
			const skipped: string[] = [];
			if (result.skippedDuplicate > 0) skipped.push(m.subscriptions_members_skipped_duplicates({ count: result.skippedDuplicate }));
			if (result.skippedVmess > 0) skipped.push(`vmess: ${result.skippedVmess}`);
			if (skipped.length > 0) {
				notifications.warning(m.subscriptions_members_skipped({ items: skipped.join(', ') }));
			}
			// Ошибки разбора доезжали до ответа, но нигде не показывались:
			// сервер просто исчезал из подписки без причины.
			const parseErrors = result.parseErrors ?? [];
			if (parseErrors.length > 0) {
				// Причины дедуплицируем: у подписки на сотню узлов одного
				// протокола это одна и та же фраза сто раз.
				const reasons = groupLinkImportErrors(parseErrors);
				const shown = reasons.slice(0, 3);
				const rest = reasons.length - shown.length;
				const reasonsText = shown.join('; ');
				notifications.warning(
					rest > 0
						? m.subscriptions_members_parse_errors_more({ count: parseErrors.length, reasons: reasonsText, rest })
						: m.subscriptions_members_parse_errors({ count: parseErrors.length, reasons: reasonsText })
				);
			}
			const updated = await api.getSubscription(subscription.id);
			const infoN = updated.infoItems?.length ?? 0;
			const rejN = updated.rejectedMembers?.length ?? 0;
			const extra: string[] = [];
			if (infoN > beforeInfo) extra.push(`+${infoN - beforeInfo} info`);
			if (rejN > beforeRejected) extra.push(m.subscriptions_members_extra_rejected({ count: rejN - beforeRejected }));
			if (extra.length > 0) {
				notifications.info(m.subscriptions_members_after_refresh({ items: extra.join(', ') }));
			}
			onUpdated();
		} catch (e) {
			// Сообщение несёт внутри английскую строку разбора («Первая ошибка
			// парсера: …») — прогоняем через ту же обёртку, что и остальные.
			lastError = e instanceof Error ? translateKnownError(e.message) : m.subscriptions_members_refresh_failed();
		} finally {
			refreshing = false;
		}
	}

	async function pickActive(memberTag: string): Promise<void> {
		// Urltest auto-selects fastest member; manual pick is rejected by backend
		// with 409. Tell the user how to switch to selector mode.
		if (isAutoSelectMode(subscription.mode)) {
			notifications.info(
				m.subscriptions_members_urltest_notice({ mode: subscriptionModeLabel(subscription.mode) }),
				{ duration: 9000 },
			);
			return;
		}
		if (memberTag === subscription.activeMember) return;
		switching = memberTag;
		lastError = '';
		try {
			await api.setSubscriptionActiveMember(subscription.id, memberTag);
			if (onActiveMemberChanged) {
				onActiveMemberChanged(memberTag);
			} else {
				onUpdated();
			}
		} catch (e) {
			lastError = e instanceof Error ? e.message : m.subscriptions_picker_switch_failed();
		} finally {
			switching = null;
		}
	}

	async function createTunnel(member: SubscriptionMember): Promise<void> {
		if (creatingTunnelTag !== null) return;
		creatingTunnelTag = member.tag;
		lastError = '';
		try {
			const created = await api.createTunnelFromSubscriptionMember(subscription.id, member.tag);
			singboxTunnels.invalidate();
			const msg = created.kernelInterface
				? m.subscriptions_members_to_tunnel_created_iface({ tag: created.tag, iface: created.kernelInterface })
				: m.subscriptions_members_to_tunnel_created({ tag: created.tag });
			notifications.success(msg);
		} catch (e) {
			const err = e as {
				status?: number;
				body?: { code?: string; data?: { existingTag?: string } };
				message?: string;
			};
			if (err?.status === 409 && err?.body?.code === 'TUNNEL_DUPLICATE') {
				const existingTag = err.body.data?.existingTag;
				notifications.warning(
					existingTag
						? m.subscriptions_members_to_tunnel_duplicate({ tag: existingTag })
						: translateKnownError(err.message ?? m.subscriptions_members_to_tunnel_failed()),
				);
				return;
			}
			const msg = e instanceof Error ? translateKnownError(e.message) : m.subscriptions_members_to_tunnel_failed();
			lastError = msg;
			notifications.error(msg);
		} finally {
			creatingTunnelTag = null;
		}
	}

	let ownsBandwidthBatch = $state(false);
	onDestroy(() => { if (ownsBandwidthBatch) stopBandwidthChecks(); });

	async function measureVisible() {
		if (bandwidthCheck.tag) return;
		const tags = visibleMembers.map(m => m.tag);
		const active = effectiveActiveMember;
		const ordered = active && tags.includes(active) ? [active, ...tags.filter(tag => tag !== active)] : tags;
		ownsBandwidthBatch = true;
		try {
			await checkBandwidth(ordered);
		} finally {
			ownsBandwidthBatch = false;
		}
	}

	async function testAll(): Promise<void> {
		if (batchTesting) return;
		const targets = visibleMembers;
		const tags = targets.map((member) => member.tag);
		if (tags.length === 0) return;
		batchTesting = true;
		batchProgress = { done: 0, total: tags.length };
		try {
			let done = 0;
			await runWithConcurrency(tags, 4, async (tag) => {
				await triggerDelayCheck(tag);
				done += 1;
				batchProgress = { done, total: tags.length };
			});
		} finally {
			batchTesting = false;
		}
	}

	async function clearOrphans(): Promise<void> {
		if (clearingOrphans || subscription.orphanTags.length === 0) return;
		clearingOrphans = true;
		lastError = '';
		try {
			await api.deleteSubscriptionOrphans(subscription.id);
			confirmClearOrphans = false;
			onUpdated();
		} catch (e) {
			lastError = e instanceof Error ? e.message : m.subscriptions_members_clear_orphans_failed();
		} finally {
			clearingOrphans = false;
		}
	}

	function toggleSelectMode(): void {
		selectMode = !selectMode;
		if (!selectMode) {
			selected = new Set();
			confirmExcludeSelected = false;
		}
	}

	function toggleSel(tag: string): void {
		const next = new Set(selected);
		if (next.has(tag)) next.delete(tag);
		else next.add(tag);
		selected = next;
	}

	function selectAll(): void {
		selected = new Set(visibleMembers.map((member) => member.tag));
	}

	function excludeOne(tag: string): void {
		const member = memberList.find((member) => member.tag === tag);
		if (member) pendingExclude = member;
	}

	async function confirmExcludeOne(): Promise<void> {
		if (!pendingExclude || excluding) return;
		excluding = true;
		lastError = '';
		try {
			await api.excludeSubscriptionMembers(subscription.id, [pendingExclude.tag]);
			pendingExclude = null;
			onUpdated();
		} catch (e) {
			lastError = e instanceof Error ? e.message : m.subscriptions_members_exclude_failed();
		} finally {
			excluding = false;
		}
	}

	async function excludeSelected(): Promise<void> {
		if (excluding || selectedVisible.size === 0) return;
		excluding = true;
		lastError = '';
		try {
			await api.excludeSubscriptionMembers(subscription.id, [...selectedVisible]);
			selected = new Set();
			selectMode = false;
			confirmExcludeSelected = false;
			onUpdated();
		} catch (e) {
			lastError = e instanceof Error ? e.message : m.subscriptions_members_exclude_failed();
		} finally {
			excluding = false;
		}
	}

	$effect(() => {
		const nonce = autoDelayCheckNonce;
		const hasMembers = memberList.length > 0;

		if (nonce <= 0 || nonce === lastAutoDelayCheckNonce) return;
		lastAutoDelayCheckNonce = nonce;
		if (!hasMembers || batchTesting) return;

		untrack(() => {
			void testAll();
		});
	});
</script>

{#snippet createIcon()}
	<CreateIcon />
{/snippet}

{#snippet refreshIcon()}
	<RefreshCcw size={14} strokeWidth={2} aria-hidden="true" />
{/snippet}

{#snippet testAllIcon()}
	<CheckLine size={14} strokeWidth={2} aria-hidden="true" />
{/snippet}

{#snippet banIcon()}
	<Ban size={14} strokeWidth={2} aria-hidden="true" />
{/snippet}

{#if selectMode}
	<header class="head select-bar">
		<div class="select-info">{m.subscriptions_members_selected_of({ selected: selectedVisible.size, total: memberList.length })}</div>
		<div class="actions">
			<Button
				variant="ghost"
				size="sm"
				disabled={excluding || visibleMembers.length === 0}
				onclick={selectAll}
			>
				{m.subscriptions_preview_select_all()}
			</Button>
			{#if confirmExcludeSelected}
				<Button
					variant="danger"
					size="sm"
					disabled={excluding || selectedVisible.size === 0}
					loading={excluding}
					iconBefore={banIcon}
					onclick={excludeSelected}
				>
					{excluding ? m.subscriptions_members_excluding() : m.subscriptions_members_confirm_count({ count: selectedVisible.size })}
				</Button>
				<Button variant="ghost" size="sm" disabled={excluding} onclick={() => (confirmExcludeSelected = false)}>
					{m.common_back()}
				</Button>
			{:else}
				<Button
					variant="danger"
					size="sm"
					disabled={excluding || selectedVisible.size === 0}
					iconBefore={banIcon}
					onclick={() => (confirmExcludeSelected = true)}
				>
					{m.subscriptions_members_exclude_selected({ count: selectedVisible.size })}
				</Button>
				<Button variant="ghost" size="sm" disabled={excluding} onclick={toggleSelectMode}>
					{m.common_cancel()}
				</Button>
			{/if}
		</div>
	</header>
{:else}
	<header class="head">
		<div class="head-info">
			<div class="lbl">{modeLabel}</div>
			<div class="val mono">{subscription.selectorTag}</div>
		</div>
		<div class="actions">
			{#if subscription.isInline}
				<Button variant="primary" size="sm" onclick={() => (addOpen = true)} iconBefore={createIcon}>
					{m.subscriptions_members_add_server()}
				</Button>
			{:else}
				<Button
					variant="primary"
					size="sm"
					disabled={refreshing}
					loading={refreshing}
					iconBefore={refreshIcon}
					onclick={refresh}
				>
					{refreshing ? m.subscriptions_members_refreshing() : m.subscriptions_members_refresh_now()}
				</Button>
			{/if}
			<Button
				variant="ghost"
				size="sm"
				disabled={batchTesting || visibleMembers.length === 0}
				loading={batchTesting}
				iconBefore={testAllIcon}
				onclick={testAll}
			>
				{#if batchTesting}
					{m.subscriptions_members_testing_progress({ done: batchProgress.done, total: batchProgress.total })}
				{:else}
					{m.subscriptions_bandwidth_check_delays()}
				{/if}
			</Button>
			{#if ownsBandwidthBatch}
				<Button variant="ghost" size="sm" onclick={stopBandwidthChecks}>
					{m.subscriptions_bandwidth_stop({ done: bandwidthCheck.done, total: bandwidthCheck.total })}
				</Button>
			{:else if $bandwidthSupported}
				<Button
					variant="ghost"
					size="sm"
					disabled={!!bandwidthCheck.tag || !visibleMembers.length}
					title={m.subscriptions_bandwidth_manual_hint()}
					onclick={measureVisible}
				>
					{m.subscriptions_bandwidth_check()}
				</Button>
			{/if}
			{#if isUrlSub && memberList.length > 0}
				<Button variant="ghost" size="sm" disabled={excluding} onclick={toggleSelectMode}>
					{m.common_select()}
				</Button>
			{/if}
		</div>
	</header>
{/if}

{#if lastError}
	<div class="err">{lastError}</div>
{/if}

{#if infoItems.length > 0}
	<section class="info-block">
		<div class="lbl">{m.subscriptions_members_info_title({ count: infoItems.length, max: MAX_SUBSCRIPTION_INFO_ITEMS })}</div>
		<ul class="info-list">
			{#each infoItems as item (item.id)}
				<li class="info-card">
					<span class="info-text">{item.label}</span>
					<div class="info-card-actions">
						<button
							type="button"
							class="info-remove-btn"
							title={m.subscriptions_members_info_reject()}
							aria-label={m.subscriptions_members_info_reject_aria({ label: item.label })}
							disabled={removingInfoId !== null}
							onclick={() => removeInfoItem(item.id)}
						>
							<PanelBottomClose size={14} aria-hidden="true" />
						</button>
					</div>
				</li>
			{/each}
		</ul>
	</section>
{/if}

{#if memberList.length === 0}
	<div class="empty">{m.subscriptions_members_not_loaded()}</div>
{:else}
	<div class="hint">{modeHint}</div>
	{#if layout === 'list'}
		<div class="awg-summary-row">
			<StatStrip>
				<Stat value={`${membersListStats.count}`} label={m.subscriptions_card_detail_servers()} sub={m.subscriptions_members_stat_in_subscription()} />
				<Stat
					value={membersListStats.avgDelayMs !== null ? `${membersListStats.avgDelayMs} ms` : '—'}
					label={m.singbox_tabs_avg_delay()}
					sub={m.singbox_tabs_avg_delay_sub()}
				/>
				<Stat
					value={membersListStats.minDelayMs !== null ? `${membersListStats.minDelayMs} ms` : '—'}
					label={m.subscriptions_list_min_delay()}
					sub={m.subscriptions_members_stat_best_of_latest()}
				/>
				<Stat
					value={membersListStats.minDelayMs !== null ? membersListStats.bestDelayServer : '—'}
					label={m.subscriptions_members_stat_delay_leader()}
					sub={membersListStats.minDelayMs !== null
						? `${membersListStats.minDelayMs} ms${membersListStats.bestDelayProtocol ? ` · ${membersListStats.bestDelayProtocol}` : ''}`
						: m.subscriptions_members_stat_no_samples()}
				/>
			</StatStrip>
		</div>
		{/if}
		<SubscriptionMemberList
			members={visibleMembers}
			allMembers={memberList}
			minKbps={subscription.urlTest?.bandwidthTest?.minKbps}
			{effectiveActiveMember}
			{switching}
			{layout}
			isInline={subscription.isInline}
			{removingTag}
			minDelayMs={membersListStats.minDelayMs}
			{isUrlSub}
			{selectMode}
			selected={selectedVisible}
			{excluding}
			{creatingTunnelTag}
			{availableProtocols}
			{excludedProtocols}
			{searchQuery}
			sortKey={$subscriptionMembersTableSort.sortBy}
			sortAsc={$subscriptionMembersTableSort.sortAsc}
			onpick={pickActive}
			onremove={requestRemove}
			ontoggle={toggleSel}
			onexclude={excludeOne}
			oncreatetunnel={createTunnel}
			onSearchChange={(q) => (searchQuery = q)}
			onToggleProtocol={toggleProtocol}
			onSelectAllProtocols={selectAllProtocols}
			onClearAllProtocols={clearAllProtocols}
			onResetFilters={resetFilters}
			onSortToggle={(key) => subscriptionMembersTableSort.toggleSort(key)}
			onSortSelect={(key) => subscriptionMembersTableSort.setSortBy(key)}
			onSortDirToggle={() => subscriptionMembersTableSort.toggleDir()}
		/>
	{/if}

<Modal
	open={addOpen}
	title={m.subscriptions_members_add_server()}
	size="md"
	onclose={() => {
		if (adding) return;
		addOpen = false;
		addLink = '';
		addError = '';
	}}
>
	<form
		class="add-form"
		onsubmit={(e) => {
			e.preventDefault();
			void addMember();
		}}
	>
		<label class="add-row">
			<span class="add-lbl">{m.subscriptions_members_share_link()}</span>
			<input
				class="add-inp"
				type="text"
				bind:value={addLink}
				placeholder="vless://... or trojan://... or hysteria2://... or mieru://..."
				autocomplete="off"
				required
			/>
		</label>
		{#if addError}<div class="err">{addError}</div>{/if}
	</form>
	{#snippet actions()}
		<Button
			variant="ghost"
			disabled={adding}
			onclick={() => {
				addOpen = false;
				addLink = '';
				addError = '';
			}}
		>
			{m.common_cancel()}
		</Button>
		<Button variant="primary" disabled={adding || !addLink.trim()} loading={adding} onclick={addMember}>
			{adding ? m.subscriptions_members_adding() : m.common_add()}
		</Button>
	{/snippet}
</Modal>

<Modal
	open={pendingRemove !== null}
	title={m.subscriptions_members_remove_title()}
	size="md"
	onclose={() => {
		if (removingTag) return;
		pendingRemove = null;
	}}
>
	{#if pendingRemove}
		<p>
			{m.subscriptions_list_col_server()}
			<strong>{pendingRemove.label || formatHostPort(pendingRemove.server, pendingRemove.port)}</strong>
			{m.subscriptions_members_remove_after()}
		</p>
		{#if memberList.length === 1}
			<p class="warn">
				{m.subscriptions_members_remove_last_warning()}
			</p>
		{/if}
	{/if}
	{#snippet actions()}
		<Button
			variant="ghost"
			disabled={removingTag !== null}
			onclick={() => (pendingRemove = null)}
		>
			{m.common_cancel()}
		</Button>
		<Button
			variant="danger"
			disabled={removingTag !== null}
			loading={removingTag !== null}
			onclick={confirmRemove}
		>
			{removingTag !== null ? m.tunnels_modals_deleting() : m.common_delete()}
		</Button>
	{/snippet}
</Modal>

<Modal
	open={pendingExclude !== null}
	title={m.subscriptions_members_exclude_title()}
	size="md"
	onclose={() => {
		if (excluding) return;
		pendingExclude = null;
	}}
>
	{#if pendingExclude}
		<p>
			{m.subscriptions_list_col_server()}
			<strong>{pendingExclude.label || formatHostPort(pendingExclude.server, pendingExclude.port)}</strong>
			{m.subscriptions_members_exclude_after()}
		</p>
	{/if}
	{#snippet actions()}
		<Button variant="ghost" disabled={excluding} onclick={() => (pendingExclude = null)}>
			{m.common_cancel()}
		</Button>
		<Button
			variant="danger"
			disabled={excluding}
			loading={excluding}
			iconBefore={banIcon}
			onclick={confirmExcludeOne}
		>
			{excluding ? m.subscriptions_members_excluding() : m.subscriptions_list_exclude_btn()}
		</Button>
	{/snippet}
</Modal>

{#if rejectedMembers.length > 0}
	<section class="rejected">
		<div class="rejected-head">
			<div>
				<div class="lbl warn">{m.subscriptions_members_rejected_title({ count: rejectedMembers.length })}</div>
				<div class="hint">
					{m.subscriptions_members_rejected_hint()}
				</div>
			</div>
		</div>
		<div class="rejected-list">
			{#each rejectedMembers as row, idx (`rej:${idx}:${row.tag ?? ''}:${row.reason}:${row.label ?? ''}`)}
				<div class="rejected-card">
					<div class="rejected-main">
						<div class="rejected-title">{row.label || row.tag || '—'}</div>
						<div class="rejected-meta mono">
							{#if row.protocol}{row.protocol}{/if}
							{#if row.protocol && row.server}
								{' '}
							{/if}
							{#if row.server}
								{row.server}{#if row.port}:{row.port}{/if}
							{/if}
							{#if row.protocol || row.server}
								·
							{/if}
							{row.reason}
						</div>
					</div>
					{#if row.tag}
						<Button
							variant="ghost"
							size="sm"
							disabled={movingToInfo !== null || infoItems.length >= MAX_SUBSCRIPTION_INFO_ITEMS}
							loading={movingToInfo === row.tag}
							onclick={() => moveRejectedToInfo(row.tag!)}
						>
							{m.subscriptions_members_move_to_info()}
						</Button>
					{/if}
				</div>
			{/each}
		</div>
	</section>
{/if}

{#if filteredMembers.length > 0}
	<section class="filtered">
		<button
			type="button"
			class="filtered-toggle"
			aria-expanded={filteredOpen}
			onclick={() => (filteredOpen = !filteredOpen)}
		>
			<span class="lbl">{m.subscriptions_members_filtered_title({ count: filteredMembers.length })}</span>
			<span class="filtered-chevron" class:open={filteredOpen} aria-hidden="true">▸</span>
		</button>
		{#if filteredOpen}
			<div class="hint">
				{m.subscriptions_members_filtered_hint()}
			</div>
			<div class="grid">
				{#each filteredMembers as member (member.tag)}
					<div class="filtered-card">
						<div class="filtered-main">
							<div class="filtered-title">{member.label || formatHostPort(member.server, member.port)}</div>
							<div class="filtered-meta mono">
								{member.protocol} · {formatHostPort(member.server, member.port)}
							</div>
						</div>
					</div>
				{/each}
			</div>
		{/if}
	</section>
{/if}

{#if subscription.orphanTags.length > 0}
	<section class="orphans">
		<div class="orphans-head">
			<div>
				<div class="lbl warn">{m.subscriptions_members_orphans_title({ count: subscription.orphanTags.length })}</div>
				<div class="hint">
					{m.subscriptions_members_orphans_hint()}
				</div>
			</div>
			<div class="orphan-actions">
				{#if confirmClearOrphans}
					<Button
						variant="danger"
						size="sm"
						disabled={clearingOrphans}
						loading={clearingOrphans}
						onclick={clearOrphans}
					>
						{clearingOrphans ? m.subscriptions_members_clearing() : m.common_delete()}
					</Button>
					<Button
						variant="ghost"
						size="sm"
						disabled={clearingOrphans}
						onclick={() => (confirmClearOrphans = false)}
					>
						{m.common_cancel()}
					</Button>
				{:else}
					<Button variant="ghost" size="sm" onclick={() => (confirmClearOrphans = true)}>
						{m.subscriptions_members_clear_orphans()}
					</Button>
				{/if}
			</div>
		</div>
		<div class="grid">
			{#each subscription.orphanTags as tag (tag)}
				<div class="orphan-card mono">{tag}</div>
			{/each}
		</div>
	</section>
{/if}

<style>
	.head {
		display: flex;
		justify-content: space-between;
		align-items: center;
		gap: 1rem;
		margin-bottom: 1rem;
	}
	.head-info { display: flex; flex-direction: column; gap: 0.2rem; }
	.actions { display: flex; gap: 0.5rem; align-items: center; }
	.select-bar {
		padding: 0.5rem 0.75rem;
		border: 1px solid var(--color-accent-border);
		border-radius: 10px;
		background: var(--color-accent-tint);
	}
	.select-info {
		font-size: 0.85rem;
		font-weight: 600;
		color: var(--color-accent);
	}
	@media (max-width: 640px) {
		.head {
			display: grid;
			grid-template-columns: minmax(0, 1fr);
			align-items: stretch;
			gap: 0.55rem;
		}

		.head-info {
			flex-direction: row;
			align-items: baseline;
			gap: 0.35rem;
			width: 100%;
			min-width: 0;
		}

		.head-info .lbl {
			flex: 0 0 auto;
			white-space: nowrap;
		}

		.head-info .lbl::after {
			content: ':';
		}

		.head-info .val {
			flex: 1 1 auto;
			min-width: 0;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
		}

		.actions {
			display: grid;
			grid-template-columns: repeat(2, minmax(0, 1fr));
			align-items: stretch;
			gap: 0.5rem;
			width: 100%;
		}

		/* Select-mode bar: stack buttons in one column so the long
		   "Исключить выбранные (N)" label never overflows on narrow screens. */
		.select-bar .actions {
			grid-template-columns: minmax(0, 1fr);
		}

		.actions :global(.btn) {
			width: 100%;
			min-width: 0;
			justify-content: center;
			border: 1px solid var(--color-border);
		}
	}
	.lbl {
		font-size: 0.7rem;
		color: var(--color-text-muted);
		text-transform: uppercase;
		letter-spacing: 0.5px;
	}
	.lbl.warn { color: #d29922; }
	.val { color: var(--color-text-primary); font-size: 0.85rem; }
	.err { color: #f85149; font-size: 0.85rem; margin-bottom: 0.6rem; }
	.hint { color: var(--color-text-muted); font-size: 0.82rem; margin-bottom: 0.8rem; }
	.empty {
		padding: 2rem;
		text-align: center;
		color: var(--color-text-muted);
		border: 1px dashed var(--color-border);
		border-radius: 6px;
	}
	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(100%, 280px), 1fr));
		gap: 0.8rem;
		justify-items: stretch;
		align-items: stretch;
	}
	.info-block {
		margin-bottom: 1rem;
		padding: 0.75rem 1rem;
		border: 1px solid var(--color-border);
		border-radius: 10px;
		background: var(--color-bg-secondary);
	}
	.info-list {
		list-style: none;
		margin: 0.5rem 0 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
	}
	.info-card {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
		padding: 0.5rem 0.65rem;
		border-radius: 8px;
		background: var(--color-bg-primary);
	}
	.info-text {
		font-size: 0.9rem;
		color: var(--color-text-primary);
	}
	.info-card-actions {
		display: flex;
		align-items: center;
		gap: 0.35rem;
		flex-shrink: 0;
	}
	.info-remove-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		padding: 0;
		border: none;
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--color-text-muted);
		cursor: pointer;
	}
	.info-remove-btn:hover:not(:disabled) {
		color: var(--color-danger, #f85149);
		background: color-mix(in srgb, var(--color-danger, #f85149) 12%, transparent);
	}
	.info-remove-btn:disabled {
		opacity: 0.45;
		cursor: not-allowed;
	}
	.info-remove-btn:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}
	.rejected {
		margin-top: 1.5rem;
		padding-top: 1rem;
		border-top: 1px solid var(--color-border);
	}
	.rejected-head {
		margin-bottom: 0.8rem;
	}
	.rejected-list {
		display: flex;
		flex-direction: column;
		gap: 0.6rem;
	}
	.rejected-card {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: 0.75rem;
		padding: 12px 14px;
		border: 1px dashed var(--color-border);
		border-radius: 10px;
	}
	.rejected-title {
		font-size: 0.88rem;
		color: var(--color-text-primary);
	}
	.rejected-meta {
		font-size: 0.75rem;
		color: var(--color-text-muted);
		margin-top: 0.25rem;
	}
	.filtered {
		margin-top: 1.5rem;
		padding-top: 1rem;
		border-top: 1px solid var(--color-border);
	}
	.filtered-toggle {
		display: flex;
		align-items: center;
		gap: 0.4rem;
		padding: 0;
		margin-bottom: 0.6rem;
		border: none;
		background: transparent;
		cursor: pointer;
		font: inherit;
	}
	.filtered-toggle .lbl {
		color: var(--color-text-muted);
	}
	.filtered-chevron {
		display: inline-block;
		font-size: 0.75rem;
		color: var(--color-text-muted);
		transition: transform 120ms ease;
	}
	.filtered-chevron.open {
		transform: rotate(90deg);
	}
	.filtered-card {
		display: flex;
		align-items: flex-start;
		gap: 0.6rem;
		padding: 12px 14px;
		border: 1px dashed var(--color-border);
		border-radius: 10px;
		opacity: 0.75;
	}
	.filtered-main {
		flex: 1 1 auto;
		min-width: 0;
	}
	.filtered-title {
		font-size: 0.88rem;
		color: var(--color-text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.filtered-meta {
		font-size: 0.75rem;
		color: var(--color-text-muted);
		margin-top: 0.25rem;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.orphans {
		margin-top: 1.5rem;
		padding-top: 1rem;
		border-top: 1px solid var(--color-border);
	}
	.orphans-head {
		display: flex;
		justify-content: space-between;
		align-items: flex-start;
		gap: 1rem;
		margin-bottom: 0.8rem;
	}
	.orphan-actions {
		display: flex;
		gap: 0.5rem;
		flex-shrink: 0;
	}
	.orphan-card {
		padding: 14px 16px;
		border: 1px dashed var(--color-border);
		border-radius: 10px;
		font-size: 0.8rem;
		color: var(--color-text-muted);
	}
	.mono { font-family: var(--font-mono, ui-monospace, monospace); }
	@media (max-width: 720px) {
		.orphans-head {
			flex-direction: column;
		}
		.orphan-actions {
			width: 100%;
			flex-wrap: wrap;
		}
	}

	.add-form { display: flex; flex-direction: column; gap: 0.5rem; }
	.add-row { display: flex; flex-direction: column; gap: 0.3rem; }
	.add-lbl { font-size: 0.85rem; color: var(--color-text-muted); }
	.add-inp {
		padding: 0.5rem 0.7rem;
		background: var(--color-bg-primary);
		border: 1px solid var(--color-border);
		border-radius: 4px;
		color: var(--color-text-primary);
		font-family: var(--font-mono, ui-monospace, monospace);
		font-size: 0.82rem;
	}
	.warn { color: #d29922; font-size: 0.85rem; }

	@media (max-width: 900px) {
		.grid {
			grid-template-columns: repeat(auto-fit, minmax(min(100%, 250px), 1fr));
		}
	}

	@media (max-width: 640px) {
		.grid {
			grid-template-columns: 1fr;
		}
	}

	.awg-summary-row {
		margin-bottom: 0.75rem;
	}
</style>
