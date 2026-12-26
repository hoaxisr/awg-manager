<script lang="ts">
	// Маршрутизация движка shoes (rust/crates/awgm-mod-shoes/BEHAVIOR.md): данные и действия — в ShoesPage,
	// правки копятся в черновике и уходят по «Сохранить».
	import { onMount, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { ApiError } from '$lib/api/core';
	import { LoadError, LoadingSpinner, ModuleDown, PageContainer, PageHeader } from '$lib/components/layout';
	import { LeaveGuard } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import {
		AdvancedSection,
		EditWindow,
		errorText,
		fieldPlace,
		GroupsSection,
		ListsSection,
		mode,
		moveRule,
		placeText,
		PROBLEMS,
		problems,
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
		type Editing,
		type Place,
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
	/** Открытое окно правки; из правила — поверх него. */
	let editing = $state.raw<Editing | null>(null);
	/** В правиле и в окне есть ещё не взятое в черновик. */
	let typed = $state({ rule: false, window: false });

	// Не в снятии эффекта: там состояние читается прежним, и только что взятая правка пропала бы.
	$effect(() => {
		if (opened !== null) last = opened;
		else typed.rule = false;
		if (editing === null) typed.window = false;
		const on = opened !== null || editing !== null;
		untrack(() => shoes.hold(on));
	});

	// Окно, открытое из правила, правило не переживает: добавленное отмечать было бы негде.
	$effect(() => {
		void opened;
		untrack(() => (editing = null));
	});

	/** «Назад» браузера закрытое правило не открывает. Без noScroll — в начало страницы, мимо строки, на которой фокус. */
	const toList = () => void goto('/engine/shoes', { replaceState: true, keepFocus: true, noScroll: true });

	// Такой строки нет: иначе после добавленного правила тот же адрес открыл бы чужое.
	$effect(() => {
		if (model && opened === null && $page.url.searchParams.has('rule')) toList();
	});

	/** Поля — по одному: новый объект заставил бы редактор снова записать в него `true`, и о том же спросили бы дважды. */
	function forget() {
		typed.rule = false;
		typed.window = false;
	}

	/** Обратно к списку. */
	function closeRule(next: Draft | null, row: number | 'new' | null) {
		if (next) shoes.edit(next);
		last = row;
		typed.rule = false;
		toList();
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
	const place = $derived(refused && model ? placeText(refused, model) : '');
	const ruleError = $derived(
		refused?.section === 'rules' ? { row: refused.index ?? null, text: errorText(shoes.saveError, 'save') } : null,
	);
	const errorIn = (section: Place['section']) =>
		refused?.section === section && refused.index !== undefined
			? { index: refused.index, text: errorText(shoes.saveError, 'save') }
			: null;

	const problem = $derived.by(() => {
		const [first] = model ? problems(model) : [];
		return first && model ? m.m_shoes_save_at({ place: placeText(first.place, model), reason: PROBLEMS[first.kind]() }) : '';
	});

	/** Нескачанный список бывает уже убран из черновика: открывать нечего. */
	const failedListHere = $derived(model?.ruleSets.some((x) => x.tag === shoes.state?.lastError?.ruleList?.tag) ?? false);

	/** Слова — по коду модуля, его ответ — под «Подробности». */
	function worded(e: unknown): unknown {
		const text = errorText(e);
		return text ? new Error(text.replace(/^.(?=\p{Ll})/u, (c) => c.toLowerCase()), { cause: e }) : e;
	}
</script>

<!-- Правило открыто, даже если компонент пропал: иначе недописанное потерялось бы. Конец сессии его теряет (`kept`). -->
{#snippet editor(d: Draft, i: number | 'new')}
	{@const rule = i === 'new' ? null : d.model.rules[i]}
	<RuleEditor
		{rule}
		model={d.model}
		state={shoes.state}
		tunnels={shoes.tunnels}
		busy={shoes.saving}
		bind:touched={typed.rule}
		ondone={(r) => closeRule(putRule(d, i === 'new' ? null : i, r), i === 'new' ? d.model.rules.length : i)}
		oncancel={() => closeRule(null, i)}
		ondelete={i === 'new' ? undefined : () => closeRule(removeRule(d, i), i)}
		onaddlist={(from, added) => (editing = from === 'sets' ? { kind: 'sets', added } : { kind: 'list', tag: null, added })}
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
					noRules={shoes.base?.rules.length === 0}
					titleOf={listTitle}
					tunnelName={nameOf}
					busy={shoes.toggling}
					error={shoes.toggleError}
					ontoggle={(on) => shoes.setEnabled(on)}
					onopenlist={failedListHere ? (tag, focus) => (editing = { kind: 'list', tag, focus }) : undefined}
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
					<section class="kv-section">
						<h2 class="kv-title">{m.m_shoes_groups_title()}</h2>
						<p class="kv-desc">{m.m_shoes_groups_desc()}</p>
						<GroupsSection
							{model}
							state={shoes.state}
							nodes={shoes.nodes}
							tunnels={shoes.tunnels}
							choosing={shoes.choosing}
							chooseError={shoes.chooseError}
							error={errorIn('groups')}
							onopen={(tag) => (editing = { kind: 'group', tag })}
							onchoose={(group, tunnel) => shoes.choose(group, tunnel)}
						/>
					</section>
					<section class="kv-section">
						<h2 class="kv-title">{m.m_shoes_lists_title()}</h2>
						<p class="kv-desc">{m.m_shoes_lists_desc()}</p>
						<ListsSection
							draft={shoes.draft}
							base={shoes.base ?? model}
							state={shoes.state}
							tunnels={shoes.tunnels}
							error={errorIn('lists')}
							onopen={(tag) => (editing = { kind: 'list', tag })}
							onsets={() => (editing = { kind: 'sets' })}
						/>
					</section>
					<AdvancedSection
						draft={shoes.draft}
						base={shoes.base ?? model}
						state={shoes.state}
						{listTitle}
						error={refused?.section === 'advanced' ? { place: refused, text: errorText(shoes.saveError, 'save') } : null}
						onedit={(d) => shoes.edit(d)}
						onopen={(index) => (editing = { kind: 'rewrite', index })}
					/>
				{/if}
			</div>
			<SavePanel page={shoes} {place} {problem} />
		{/if}
	{/if}
</PageContainer>

{#if shoes.draft && editing}
	<EditWindow page={shoes} draft={shoes.draft} {editing} bind:touched={typed.window} onclose={() => (editing = null)} />
{/if}

<LeaveGuard
	dirty={shoes.dirty || typed.rule || typed.window}
	typed={typed.rule || typed.window}
	text={m.m_shoes_leave_text()}
	typedText={m.m_shoes_leave_typed()}
	ondiscard={() => {
		forget();
		shoes.cancel();
	}}
	ondrop={forget}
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

	/* Вместе с промежутком — 28 px, на телефоне 32. */
	.sections .kv-section + .kv-section {
		margin-top: 16px;
	}

	@media (max-width: 760px) {
		.sections .kv-section + .kv-section {
			margin-top: 20px;
		}
	}
</style>
