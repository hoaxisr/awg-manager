<script lang="ts">
	// Маршрутизация движка shoes (rust/crates/awgm-mod-shoes/BEHAVIOR.md): данные и действия — в ShoesPage,
	// правки копятся в черновике и уходят по «Сохранить».
	import { onMount, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { ApiError } from '$lib/api/core';
	import { LoadError, LoadingSpinner, PageContainer, PageHeader } from '$lib/components/layout';
	import { LeaveGuard } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import {
		Added,
		DisableAsk,
		EditWindow,
		fieldPlace,
		errorText,
		placeText,
		PROBLEMS,
		problems,
		putRuleWithSets,
		removeRule,
		RestEditor,
		RoutingTabs,
		RuleEditor,
		SavePanel,
		setRest,
		ShoesPage,
		StatePanel,
		tabOf,
		tunnelName,
		type Draft,
		type Editing,
		type Spot,
	} from '$lib/modules/shoes';

	const shoes = new ShoesPage();
	let disabling = $state<DisableAsk>();
	/** Добавленное окнами из открытого правила и готовых наборов: закрытые без применения ничего не оставляют. */
	const added = new Added(shoes);
	onMount(() => {
		const stop = shoes.start();
		// Снятая страница (кончилась сессия) хранит черновик — без того, что добавлено из недописанного правила.
		return () => {
			added.undo();
			stop();
		};
	});

	const model = $derived(shoes.draft?.model ?? null);

	/** Открытое правило — строка черновика из `?rule=`; несуществующей нет и вида. */
	const opened = $derived.by(() => {
		const param = $page.url.searchParams.get('rule');
		if (param === 'new' || param === 'rest') return param;
		return param !== null && /^\d+$/.test(param) && Number(param) < (model?.rules.length ?? 0) ? Number(param) : null;
	});
	/** Закладка — в адресе; правило и так на «Правилах». */
	const asked = $derived($page.url.searchParams.get('tab'));
	const tab = $derived(tabOf(asked));
	/** Правило, из которого вернулись. */
	let last = $state<Spot | 'new' | null>(null);
	/** Открытое окно правки; из правила — поверх него. */
	let editing = $state.raw<Editing | null>(null);
	/** В правиле и в окне есть ещё не взятое в черновик. */
	let typed = $state({ rule: false, window: false });

	// Не в снятии эффекта: там состояние читается прежним, и только что взятая правка пропала бы.
	$effect(() => {
		if (opened !== null) last = opened;
		else typed.rule = false;
		// С другой закладки возвращаются к ней самой, а не к строке правила.
		if (tab !== 'rules') last = null;
		if (editing === null) typed.window = false;
		const on = opened !== null || editing !== null;
		untrack(() => shoes.hold(on));
	});

	// Окно, открытое из правила, и добавленное им правило не переживают: добавленное отмечать было бы негде.
	$effect(() => {
		void opened;
		untrack(() => {
			editing = null;
			added.undo();
		});
	});

	/** «Назад» браузера закрытое правило не открывает. Без noScroll — в начало страницы, мимо строки, на которой фокус. */
	const toList = (to = '') => void goto(`/engine/shoes${to}`, { replaceState: true, keepFocus: true, noScroll: true });
	const toTab = (id: typeof tab) => toList(id === 'rules' ? '' : `?tab=${id}`);

	// Такой строки нет: иначе после добавленного правила тот же адрес открыл бы чужое.
	$effect(() => {
		if (model && opened === null && $page.url.searchParams.has('rule')) toList();
	});

	// Незнакомая закладка в адресе уступает открытой; рядом с правилом она ни на что не влияет.
	$effect(() => {
		if (asked !== null && asked !== tab && !$page.url.searchParams.has('rule')) toTab(tab);
	});

	/** Поля — по одному: новый объект заставил бы редактор снова записать в него `true`, и о том же спросили бы дважды. */
	function forget() {
		typed.rule = false;
		typed.window = false;
	}

	/** Обратно к списку. */
	function closeRule(next: Draft | null, row: Spot | 'new' | null) {
		if (next) {
			added.accept();
			shoes.edit(next);
		}
		last = row;
		typed.rule = false;
		toList();
	}
	/** Окно из открытого правила: добавленное им уйдёт вместе с правилом. */
	function open(d: Draft, what: Editing) {
		added.keep(d);
		editing = what;
	}
	/** Место отказа — строка черновика: правка снимает отказ раньше, чем сдвинет строки. */
	const refused = $derived.by(() => {
		const e = shoes.saveError;
		const field = e instanceof ApiError && e.code === 'shoes.invalid_model' ? e.details?.field : undefined;
		return typeof field === 'string' ? fieldPlace(field) : null;
	});
	const place = $derived(refused && model ? placeText(refused, model) : '');
	// Отказ — на своей закладке; уйти с неё можно: открывает её только новый.
	$effect(() => {
		if (refused && refused.section !== 'model') toTab(refused.section);
	});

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

{#snippet rest(d: Draft)}
	<RestEditor
		model={d.model}
		state={shoes.state}
		nodes={shoes.nodes}
		tunnels={shoes.tunnels}
		busy={shoes.saving}
		bind:touched={typed.rule}
		ondone={(t) => closeRule(setRest(d, t), 'rest')}
		oncancel={() => closeRule(null, 'rest')}
		onnewgroup={(picked) => open(d, { kind: 'group', tag: null, added: picked })}
	/>
{/snippet}

{#snippet editor(d: Draft, i: number | 'new')}
	{@const rule = i === 'new' ? null : d.model.rules[i]}
	<RuleEditor
		{rule}
		model={d.model}
		base={shoes.base ?? d.model}
		state={shoes.state}
		nodes={shoes.nodes}
		tunnels={shoes.tunnels}
		busy={shoes.saving}
		bind:touched={typed.rule}
		ondone={(r, sets) => closeRule(putRuleWithSets(d, i === 'new' ? null : i, r, sets), i === 'new' ? d.model.rules.length : i)}
		oncancel={() => closeRule(null, i)}
		ondelete={i === 'new' ? undefined : () => closeRule(removeRule(d, i), i)}
		onaddlist={(from, ticked, taken) =>
			open(d, from === 'sets' ? { kind: 'sets', added: ticked, taken } : { kind: 'list', tag: null, added: ticked })}
		onnewgroup={(picked) => open(d, { kind: 'group', tag: null, added: picked })}
	/>
{/snippet}

<PageContainer>
	{#if shoes.draft && opened !== null}
		{#key opened}
			{#if opened === 'rest'}
				{@render rest(shoes.draft)}
			{:else}
				{@render editor(shoes.draft, opened)}
			{/if}
		{/key}
	{:else}
		<PageHeader description={m.m_shoes_desc()} />

		{#if shoes.stateError}
			<LoadError title={m.m_shoes_load_state()} error={worded(shoes.stateError)} onretry={shoes.loadState} />
		{/if}
		{#if shoes.state}
			<StatePanel
				state={shoes.state}
				draft={shoes.noted}
				noRules={shoes.base?.rules.length === 0}
				titleOf={(tag) => shoes.listTitle(tag)}
				tunnelName={(id) => tunnelName(id, shoes.tunnels)}
				busy={shoes.toggling}
				error={shoes.toggleError}
				ontoggle={(on) => (on ? shoes.setEnabled(true) : void disabling?.ask())}
				onrecheck={() => void shoes.loadState()}
				onopenlist={failedListHere ? (tag, focus) => (editing = { kind: 'list', tag, focus }) : undefined}
			/>
			<DisableAsk bind:this={disabling} dns={shoes.state.clientDns} policy={(shoes.remote ?? shoes.base)?.policy.enabled ?? false} ondisable={() => shoes.setEnabled(false)} />
		{:else if !shoes.stateError}
			<LoadingSpinner />
		{/if}

		<!-- Пока идёт сохранение, правки не принимаются. -->
		<div class="sections" inert={shoes.saving}>
			{#if shoes.modelError}
				<LoadError title={m.m_shoes_load_model()} error={worded(shoes.modelError)} onretry={shoes.loadModel} />
			{/if}
			{#if shoes.tunnelsError ?? shoes.proxies.error}
				<LoadError
					title={shoes.tunnelsError ? m.m_shoes_load_tunnels() : m.m_shoes_load_proxies()}
					error={shoes.tunnelsError ?? shoes.proxies.error}
					onretry={() => Promise.all([shoes.loadTunnels(true), shoes.proxies.load()])}
				/>
			{/if}
			{#if shoes.draft}
				<RoutingTabs
					page={shoes}
					draft={shoes.draft}
					{tab}
					{refused}
					{last}
					group={$page.url.searchParams.get('group')}
					ontab={toTab}
					onrule={(i) => goto(`?rule=${i}`)}
					onedit={(what) => (editing = what)}
				/>
			{/if}
		</div>
		<SavePanel page={shoes} {place} {problem} />
	{/if}
</PageContainer>

{#if shoes.draft && editing}
	<EditWindow page={shoes} draft={shoes.draft} {editing} {added} bind:touched={typed.window} onclose={() => (editing = null)} />
{/if}

<LeaveGuard
	dirty={shoes.dirty || typed.rule || typed.window}
	typed={typed.rule || typed.window}
	text={m.m_shoes_leave_text()}
	typedText={m.m_shoes_leave_typed()}
	ondiscard={() => {
		forget();
		added.accept();
		shoes.cancel();
	}}
	ondrop={forget}
/>

<style>
	.sections {
		margin-top: 18px;
	}
</style>
