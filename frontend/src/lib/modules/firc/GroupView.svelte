<!-- Группа: карточки, черновик и его сохранение. -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { onMount, tick } from 'svelte';
	import ConflictNotice from '$lib/components/routing/ConflictNotice.svelte';
	import Columns from '$lib/components/routing/Columns.svelte';
	import EngineBar from '$lib/components/routing/EngineBar.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, ConfirmModal, LeaveGuard, RowMenu, RowMenuItem, SaveBar } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { Request } from '$lib/utils/request.svelte';
	import { serverNow } from '$lib/utils/serverClock';
	import AudienceCard from './AudienceCard.svelte';
	import { errorView } from './errors';
	import { copyOf } from './groupCopy';
	import { GroupDraft } from './groupDraft.svelte';
	import GroupDnsCard from './GroupDnsCard.svelte';
	import GroupWindows, { type GroupWindow } from './GroupWindows.svelte';
	import { headOf } from './groupHead';
	import { fieldCard, fieldRule, problemsOf, type CardId } from './groupProblems';
	import type { GroupsStore } from './groups.svelte';
	import { deleteGroup, listHosts, listPolicies, moveUp, postGroup } from './groupsApi';
	import type { Group, GroupList } from './groupTypes';
	import ListsCard from './ListsCard.svelte';
	import { iconsOf } from './listIcons';
	import { overlapsOf } from './overlap';
	import OwnRulesCard from './OwnRulesCard.svelte';
	import ServiceCheckCard from './ServiceCheckCard.svelte';
	import { getSettings } from './settingsApi';
	import TargetCard from './TargetCard.svelte';
	import { kindOf, tunnelsOf } from './targetChoice';

	interface Props {
		store: GroupsStore;
		/** Другая группа — другой черновик: владелец создаёт компонент заново. */
		id: string;
		readonly: boolean;
	}

	let { store, id, readonly }: Props = $props();

	let open = $state.raw<GroupWindow | null>(null);

	// svelte-ignore state_referenced_locally
	const draft = new GroupDraft(store, id);
	const hosts = new Loaded(listHosts);
	const policies = new Loaded(listPolicies);
	const settings = new Loaded(getSettings);
	// Без них — адреса вместо имён и нет срока проверки: страница из-за этого не прячется.
	onMount(() => void Promise.all([hosts, policies, settings].map((x) => x.reload())));

	const saved = $derived(draft.base);
	const group = $derived(draft.draft);
	const kind = $derived(group && kindOf(group));
	/** Часы роутера на момент чтения: без опроса «4 минуты» само не растёт. */
	const now = $derived.by(() => (store.groups ? serverNow() : 0));
	const interval = $derived(settings.data?.settings['app.check.serviceInterval']);
	const overlaps = $derived(group && store.groups ? overlapsOf(store.groups.map((g) => (g.id === id ? group : g)), id) : new Map());
	const desync = $derived(group ? tunnelsOf(group).some((t) => store.tunnels.some((x) => x.device === t && x.desync)) : false);

	const move = new Request();
	const copy = new Request();
	const removal = new Request();
	let removing = $state(false);
	const refusals = $derived(
		(
			[
				[store.actionError, null],
				[move.error, m.m_firc_move_up_failed()],
				[copy.error, m.m_firc_copy_failed()],
				[removal.error, m.m_firc_group_delete_failed()],
			] as const
		).flatMap(([error, title]) => {
			const view = error === null ? null : errorView(error);
			return view ? [{ text: title ?? view.text, details: view.details }] : [];
		}),
	);

	const problems = $derived(group && draft.dirty ? problemsOf(group) : []);
	const refused = $derived(draft.refused && errorView(draft.refused.error));
	const place = $derived(draft.refused && fieldCard(draft.refused.field));
	const TITLES: Record<CardId, () => string> = {
		lists: m.m_firc_card_lists,
		rules: m.m_firc_card_rules,
		target: m.m_firc_card_target,
		devices: m.audience_title,
		check: m.m_firc_card_check,
		dns: m.m_firc_card_dns,
	};

	/** Почему карточку не сохранить: отказ `fircd`, иначе — то, на что он откажет. */
	function problemAt(card: CardId): string | undefined {
		if (place !== card || !refused) return problems.find((p) => p.card === card)?.text;
		const rule = fieldRule(draft.refused!.field, group?.rules);
		return [rule?.rule, refused.details || refused.text].filter(Boolean).join(': ');
	}

	async function save(force = false) {
		await draft.save(force);
		await tick();
		if (place) document.querySelector(`[data-card="${place}"]`)?.scrollIntoView({ block: 'center' });
	}

	const showLists = (lists: GroupList[]) =>
		store.update(id, (g) => ({ ...g, lists: g.lists?.map((l) => lists.find((x) => x.id === l.id) ?? l) }));

	async function makeCopy(from: Group) {
		let created: Group;
		const done = await copy.run(async () => {
			created = await postGroup(copyOf(from));
			await store.load();
		});
		if (done) void goto(`/engine/firc/groups/${created!.id}`);
	}

	async function remove() {
		removing = false;
		if (!(await removal.run(() => deleteGroup(id)))) return;
		// Правки удалённой группы не держат на странице.
		draft.cancel();
		void goto('/engine/firc');
	}

	async function goBack() {
		await move.run(() => moveUp(id));
		await store.load();
	}
</script>

{#if group && saved}
	{@const head = headOf(saved)}
	{#snippet lead()}<EntityIcon name={iconsOf(group)[0]} size={36} />{/snippet}
	<div class="top">
		<EngineBar
			{lead}
			on={saved.enable}
			title={saved.enable ? m.m_firc_state_on() : m.m_firc_state_off()}
			label={m.m_firc_group_toggle({ name: saved.name })}
			badge={head.badge}
			busy={store.pending.has(id)}
			locked={readonly || store.pending.has(id)}
			ontoggle={(on) => void store.toggle(id, on)}
		>
			{#if !readonly}
				<span class="side">
					<Button variant="link" onclick={() => (open = 'name')}>{m.m_proxy_name_icon()}</Button>
					<RowMenu ariaLabel={m.m_firc_group_actions()}>
						{#snippet menu(close: () => void)}
							<RowMenuItem
								{close}
								disabled={draft.dirty || copy.busy}
								title={draft.dirty ? m.m_firc_copy_dirty() : undefined}
								onclick={() => void makeCopy(saved)}
							>
								{m.m_firc_copy()}
							</RowMenuItem>
							<RowMenuItem {close} danger divider disabled={removal.busy} onclick={() => (removing = true)}>{m.common_delete()}</RowMenuItem>
						{/snippet}
					</RowMenu>
				</span>
			{/if}
		</EngineBar>
		{#if head.why}<Notice tone="warn">{head.why}</Notice>{/if}
		{#each refusals as r (r.text)}<Notice tone="error" details={r.details}>{r.text}</Notice>{/each}
	</div>

	<!-- Пока пишется, правки не принимаются. -->
	<Columns disabled={draft.saving}>
		{#snippet main()}
			<ListsCard {group} {saved} {now} {readonly} problem={problemAt('lists')} onedit={draft.edit} onlists={showLists} onadd={() => (open = 'lists')} onchange={(list) => (open = list)} />
			<OwnRulesCard
				{group}
				{overlaps}
				{desync}
				{readonly}
				toggling={store.pending}
				problem={problemAt('rules')}
				onedit={draft.edit}
				ontoggle={(rule, on) => void draft.toggleRule(rule, on)}
				onadd={() => (open = 'rules')}
			/>
		{/snippet}
		{#snippet side()}
			<TargetCard
				{group}
				{saved}
				names={store}
				{now}
				{readonly}
				returning={move.busy}
				problem={problemAt('target')}
				onedit={draft.edit}
				onreturn={() => void goBack()}
			/>
			<AudienceCard {group} hosts={hosts.data} policies={policies.data} {readonly} problem={problemAt('devices')} onchange={() => (open = 'devices')} />
		{/snippet}
		{#snippet below()}
			{#if kind === 'tunnels'}
				<ServiceCheckCard
					{group}
					{saved}
					interval={typeof interval === 'number' ? interval : undefined}
					{readonly}
					problem={problemAt('check')}
					onedit={draft.edit}
				/>
			{/if}
			{#if kind === 'tunnels' || kind === 'dns'}
				<GroupDnsCard {group} {saved} {now} {readonly} problem={problemAt('dns')} onedit={draft.edit} />
			{/if}
		{/snippet}
	</Columns>

	<GroupWindows
		{open}
		{group}
		names={store}
		hosts={hosts.data}
		policies={policies.data}
		{desync}
		onedit={draft.edit}
		onclose={() => (open = null)}
	/>

	<SaveBar
		dirty={draft.dirty}
		saving={draft.saving}
		disabled={draft.conflict || problems.length > 0 || store.pending.size > 0}
		onsave={() => void save()}
		oncancel={draft.cancel}
	>
		{#if draft.conflict}
			<ConflictNotice ontake={draft.cancel} onforce={() => void save(true)} />
		{:else if problems.length}
			<Notice tone="warn">{problems[0].text}</Notice>
		{/if}
		{#if refused}
			<Notice tone="error" details={refused.details}>{place ? m.m_firc_save_refused({ place: TITLES[place]() }) : refused.text}</Notice>
		{/if}
	</SaveBar>
{:else if store.groups}
	<Notice>{m.m_firc_group_missing()}</Notice>
{/if}

<ConfirmModal
	open={removing}
	title={m.m_firc_group_delete_title({ name: saved?.name || m.m_firc_group_unnamed() })}
	message={m.m_firc_group_delete_text()}
	confirmLabel={m.common_delete()}
	onConfirm={() => void remove()}
	onClose={() => (removing = false)}
/>

<LeaveGuard dirty={draft.dirty} text={m.m_firc_leave_text()} ondiscard={draft.cancel} />

<style>
	.top {
		margin-bottom: 18px;
	}

	.side {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-size: 14px;
	}
</style>
