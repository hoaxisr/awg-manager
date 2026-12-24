<script lang="ts">
	// Список по ссылке: откуда, как часто и через что скачивать.
	import { untrack } from 'svelte';
	import { ConfirmModal, Dropdown, Input, type DropdownOption } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { CoreTunnel, Model, RuleSet, ShoesState } from './api';
	import EditDrawer from './EditDrawer.svelte';
	import { draftOf, formatOf, isListUrl, listUsers, newTag, removeList, tooOften, twinsOf } from './model';
	import Notice from './Notice.svelte';
	import { titleOf, tunnelIds } from './view';
	import { INTERVALS, intervalText, rulesText, tunnelLabel } from './words';

	interface Props {
		/** `null` — новый. */
		set: RuleSet | null;
		model: Model;
		state: ShoesState | null;
		tunnels: CoreTunnel[] | null;
		/** Фокус — сразу на «Скачивать через»: список не скачался. */
		focus?: 'via';
		/** Идёт сохранение: черновик правок не принимает. */
		busy?: boolean;
		touched?: boolean;
		ondone: (set: RuleSet) => void;
		onclose: () => void;
		ondelete: () => void;
	}

	let {
		set,
		model,
		state: s,
		tunnels,
		focus,
		busy = false,
		touched = $bindable(false),
		ondone,
		onclose,
		ondelete,
	}: Props = $props();

	const from = untrack(() => set);
	let title = $state(from?.title ?? '');
	let url = $state(from?.url ?? '');
	/** Выбран вручную: по ссылке формат не виден. */
	let picked = $state<RuleSet['format'] | null>(from?.format ?? null);
	let interval = $state<string | null>(from ? from.updateInterval : '1d');
	let via = $state<string | null>(from?.via ?? null);
	/** Поля, из которых уже ушли: в недописанном ошибку не ищем. */
	let left = $state({ title: false, url: false });
	let deleting = $state(false);

	const seen = $derived(formatOf(url));
	const format = $derived(seen === null ? picked : url === from?.url ? from.format : seen);

	/** Другие списки с тем же адресом: скачивается он один раз. */
	const twins = $derived(twinsOf(model, url, format, from?.tag));
	const known = $derived(from === null ? twins.at(0) : undefined);
	const urlError = $derived.by(() => {
		if (known) return m.m_shoes_list_known({ title: titleOf(known) });
		return left.url && url !== from?.url && !isListUrl(url) ? m.m_shoes_field_list() : undefined;
	});

	const named = $derived(title.trim() !== '' || (from !== null && from.title === undefined));
	const ready = $derived(!busy && named && !known && (url === from?.url || isListUrl(url)) && format !== null);
	const typed = $derived(
		title !== (from?.title ?? '') ||
			url !== (from?.url ?? '') ||
			picked !== (from?.format ?? null) ||
			interval !== (from ? from.updateInterval : '1d') ||
			via !== (from?.via ?? null),
	);
	$effect(() => {
		touched = typed;
	});

	const kept = $derived(model.ruleCacheDir !== null);
	const often = $derived(kept && tooOften(interval));
	const intervals = $derived.by<DropdownOption[]>(() => {
		const usual = Object.keys(INTERVALS);
		// Заданное не здесь — своей строкой.
		const own = from?.updateInterval && !usual.includes(from.updateInterval) ? [from.updateInterval] : [];
		return [...own, ...usual].map((value) => ({ value, label: intervalText(value), disabled: kept && tooOften(value) }));
	});

	const DIRECT = '';
	const vias = $derived<DropdownOption[]>([
		{ value: DIRECT, label: m.m_shoes_target_direct() },
		...tunnelIds(model, tunnels, via ? [via] : []).map((id) => ({ value: id, label: tunnelLabel(id, s, tunnels), group: m.m_shoes_target_tunnels() })),
	]);

	const users = $derived(from ? listUsers(model, from.tag) : []);
	const going = $derived(from ? removeList(draftOf(model), from.tag).removedRules : []);

	function done() {
		if (!ready || format === null) return;
		ondone({
			...(from ?? { tag: newTag('list', model.ruleSets.map((x) => x.tag)) }),
			...(title.trim() === '' ? {} : { title: title.trim() }),
			url: url.trim(),
			format,
			updateInterval: interval,
			via,
		});
	}
</script>

<EditDrawer
	title={from ? m.m_shoes_list_title() : m.m_shoes_list_new()}
	{ready}
	touched={typed}
	ondone={done}
	{onclose}
	ondelete={from && !busy ? () => (users.length > 0 ? (deleting = true) : ondelete()) : undefined}
>
	<Input
		label={m.m_shoes_name()}
		value={title}
		placeholder={from && from.title === undefined ? from.tag : undefined}
		maxlength={64}
		autofocus={from === null && focus === undefined}
		error={left.title && !named ? m.m_shoes_field_title() : undefined}
		oninput={(v) => (title = v)}
		onblur={() => (left.title = true)}
		fullWidth
	/>
	<Input
		type="url"
		label={m.m_shoes_list_url()}
		value={url}
		placeholder="https://"
		error={urlError}
		spellcheck={false}
		oninput={(v) => (url = v)}
		onblur={() => (left.url = true)}
		fullWidth
	/>
	{#if seen === null && url.trim() !== '' && (left.url || url === from?.url)}
		<Dropdown
			label={m.m_shoes_list_format()}
			value={format ?? undefined}
			placeholder={m.m_shoes_list_format_pick()}
			options={[
				{ value: 'srs', label: m.m_shoes_list_format_srs() },
				{ value: 'json', label: m.m_shoes_list_format_json() },
			]}
			onchange={(v) => (picked = v as RuleSet['format'])}
			fullWidth
		/>
	{/if}
	<Dropdown
		label={m.m_shoes_col_interval()}
		value={interval ?? '1d'}
		options={intervals}
		error={often ? m.m_shoes_field_interval() : undefined}
		onchange={(v) => (interval = v === '1d' && from?.updateInterval === null ? null : v)}
		fullWidth
	/>
	<Dropdown
		label={m.m_shoes_list_via()}
		value={via ?? DIRECT}
		options={vias}
		hint={m.m_shoes_list_via_hint()}
		autofocus={focus === 'via'}
		onchange={(v) => (via = v === DIRECT ? null : v)}
		fullWidth
	/>
	{#if from && twins.length > 0}
		<Notice>
			{m.m_shoes_list_twins({ names: [from, ...twins].map((x) => m.m_shoes_quoted({ name: titleOf(x) })).join(', ') })}
		</Notice>
	{/if}
</EditDrawer>

<ConfirmModal
	open={deleting}
	title={m.m_shoes_list_delete({ title: from ? titleOf(from) : '' })}
	message={m.m_shoes_list_delete_users({ places: rulesText(users) })}
	secondary={going.length > 0 ? m.m_shoes_list_delete_rules({ places: rulesText(going), count: going.length }) : undefined}
	onConfirm={ondelete}
	onClose={() => (deleting = false)}
/>
