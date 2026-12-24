<script lang="ts">
	// Маршрутизация движка shoes (rust/crates/awgm-mod-shoes/BEHAVIOR.md): данные и действия — в ShoesPage,
	// правки копятся в черновике и уходят по «Сохранить».
	import { onMount, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { ApiError } from '$lib/api/core';
	import { LoadError, LoadingSpinner, ModuleDown, PageContainer, PageHeader } from '$lib/components/layout';
	import { m } from '$lib/i18n';
	import {
		errorText,
		fieldPlace,
		LeaveGuard,
		mode,
		moveRule,
		putRule,
		removeRule,
		RuleEditor,
		ruleRow,
		RulesTable,
		SavePanel,
		ShoesPage,
		StatePanel,
		targetView,
		titleOf,
		tunnelName,
		type Draft,
		warnings,
	} from '$lib/modules/shoes';

	const shoes = new ShoesPage();
	onMount(() => shoes.start());

	const model = $derived(shoes.draft?.model ?? null);

	/** Открытое правило — строка черновика из `?rule=`; несуществующей нет и вида. */
	const opened = $derived.by(() => {
		const param = $page.url.searchParams.get('rule');
		if (param === 'new') return param;
		return param !== null && /^\d+$/.test(param) && Number(param) < (model?.rules.length ?? 0) ? Number(param) : null;
	});
	/** Правило, из которого вернулись. */
	let last = $state<number | 'new' | null>(null);
	/** В правиле есть ещё не взятое в черновик. */
	let typed = $state(false);

	// Не в снятии эффекта: там состояние читается прежним, и только что взятая правка пропала бы.
	$effect(() => {
		const on = opened !== null;
		if (on) last = opened;
		else typed = false;
		untrack(() => shoes.hold(on));
	});

	/** Обратно к списку; «Назад» браузера закрытое правило не открывает. */
	function closeRule(next: Draft | null, row: number | 'new' | null) {
		if (next) shoes.edit(next);
		last = row;
		void goto('/engine/shoes', { replaceState: true, keepFocus: true });
	}
	const rows = $derived(model?.rules.map((r) => ruleRow(r, model, shoes.state, shoes.nodes, shoes.tunnels)) ?? []);
	/** Номера правил в состоянии — уже по чужой модели: в этом черновике они показали бы не на те строки. */
	const noted = $derived(shoes.conflict ? null : shoes.draft);
	const unrouted = $derived(
		shoes.state && noted ? warnings(shoes.state, noted).unroutedByRow : new Map<number, never>(),
	);
	const live = $derived(shoes.state !== null && mode(shoes.state) === 'on');
	const downState = $derived(shoes.stateError instanceof ApiError ? shoes.stateError.details?.state : undefined);

	/** Убранный из черновика список движок ещё держит: название — из сохранённой модели. */
	function listTitle(tag: string): string {
		return titleOf([...(model?.ruleSets ?? []), ...(shoes.base?.ruleSets ?? [])].find((x) => x.tag === tag) ?? { tag });
	}
	const nameOf = (id: string) => tunnelName(id, shoes.tunnels);

	/** Место отказа — строка черновика: правка снимает отказ раньше, чем сдвинет строки. */
	const refused = $derived.by(() => {
		const e = shoes.saveError;
		const field = e instanceof ApiError && e.code === 'shoes.invalid_model' ? e.details?.field : undefined;
		return typeof field === 'string' ? fieldPlace(field) : null;
	});
	const place = $derived.by(() => {
		const { section, index = -1 } = refused ?? {};
		if (!model || !section || section === 'model') return '';
		if (section === 'advanced') return m.m_shoes_place_advanced();
		if (section === 'rules') return index < 0 ? m.m_shoes_rule_rest() : m.m_shoes_place_rule({ rule: index + 1 });
		const item = (section === 'groups' ? model.groups : model.ruleSets)[index];
		if (!item) return '';
		return section === 'groups' ? m.m_shoes_place_group({ title: titleOf(item) }) : m.m_shoes_place_list({ title: titleOf(item) });
	});
	const ruleError = $derived(
		refused?.section === 'rules' ? { row: refused.index ?? null, text: errorText(shoes.saveError, 'save') } : null,
	);

	/** Слова — по коду модуля, его ответ — под «Подробности». */
	function worded(e: unknown): unknown {
		const text = errorText(e);
		return text ? new Error(text.replace(/^.(?=\p{Ll})/u, (c) => c.toLowerCase()), { cause: e }) : e;
	}
</script>

<!-- Правило открыто, даже если компонент пропал: иначе недописанное потерялось бы. -->
{#snippet editor(d: Draft, i: number | 'new')}
	{@const rule = i === 'new' ? null : d.model.rules[i]}
	<RuleEditor
		{rule}
		model={d.model}
		state={shoes.state}
		tunnels={shoes.tunnels}
		busy={shoes.saving}
		bind:touched={typed}
		ondone={(r) => closeRule(putRule(d, i === 'new' ? null : i, r), i === 'new' ? d.model.rules.length : i)}
		oncancel={() => closeRule(null, i)}
		ondelete={i === 'new' ? undefined : () => closeRule(removeRule(d, i), i)}
	/>
{/snippet}

<PageContainer>
	{#if shoes.draft && opened !== null}
		{#key opened}
			{@render editor(shoes.draft, opened)}
		{/key}
	{:else}
		<PageHeader description={m.m_shoes_desc()} />

		{#if shoes.down}
			<ModuleDown
				kind={shoes.down}
				title={m.nav_item_engine()}
				state={typeof downState === 'string' ? downState : undefined}
				onretry={shoes.loadState}
			/>
		{:else}
			{#if shoes.stateError}
				<LoadError title={m.m_shoes_load_state()} error={worded(shoes.stateError)} onretry={shoes.loadState} />
			{/if}
			{#if shoes.state}
				<StatePanel
					state={shoes.state}
					draft={noted}
					titleOf={listTitle}
					tunnelName={nameOf}
					busy={shoes.toggling}
					error={shoes.toggleError}
					ontoggle={(on) => shoes.setEnabled(on)}
				/>
			{:else if !shoes.stateError}
				<LoadingSpinner />
			{/if}

			<!-- Пока идёт сохранение, правки не принимаются. -->
			<div class="sections" inert={shoes.saving}>
				{#if shoes.modelError}
					<LoadError title={m.m_shoes_load_model()} error={worded(shoes.modelError)} onretry={shoes.loadModel} />
				{/if}
				{#if shoes.tunnelsError}
					<LoadError title={m.m_shoes_load_tunnels()} error={shoes.tunnelsError} onretry={shoes.loadTunnels} />
				{/if}
				{#if shoes.draft && model}
					<section class="kv-section">
						<h2 class="kv-title">{m.m_shoes_rules_title()}</h2>
						<p class="kv-desc">{m.m_shoes_rules_desc()}</p>
						<RulesTable
							draft={shoes.draft}
							{rows}
							fallback={targetView(model.fallback, model, shoes.state, shoes.nodes, shoes.tunnels)}
							state={shoes.state}
							tunnels={shoes.tunnels}
							{live}
							{unrouted}
							{listTitle}
							error={ruleError}
							focus={last}
							onmove={(i, by) => shoes.draft && shoes.edit(moveRule(shoes.draft, i, by))}
							onopen={(i) => goto(`?rule=${i}`)}
							onfallback={(target) =>
								shoes.draft && shoes.edit({ ...shoes.draft, model: { ...shoes.draft.model, fallback: target } })}
						/>
					</section>
				{/if}
			</div>
			<SavePanel page={shoes} {place} />
		{/if}
	{/if}
</PageContainer>

<LeaveGuard
	dirty={shoes.dirty || typed}
	ondiscard={() => {
		typed = false;
		shoes.cancel();
	}}
/>

<style>
	.sections {
		display: flex;
		flex-direction: column;
		gap: 12px;
		margin-top: 28px;
	}

	.sections .kv-section {
		margin-bottom: 0;
	}
</style>
