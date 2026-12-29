<!-- Окно «Новый прокси» у обоих движков: название и подписка или ссылки. Что из этого выйдет, решает страница. -->
<script lang="ts" module>
	export interface NewProxy {
		title: string;
		kind: 'subscription' | 'links';
		/** Адрес подписки или ссылки узлов, по одной на строку. Секрет: в тексты не попадает. */
		value: string;
	}
</script>

<script lang="ts">
	import { Input, SegmentedControl } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import EditDrawer from '../EditDrawer.svelte';
	import Notice from '../Notice.svelte';

	interface Props {
		saving?: boolean;
		/** Отказ сохранения: окно остаётся открытым с введённым. */
		refusal?: { text: string; details: string | null } | null;
		/** Чего не примет движок; в ответ введённое не включать. */
		check?: (draft: NewProxy) => string | null;
		onsave: (draft: NewProxy) => void;
		onclose: () => void;
	}

	let { saving = false, refusal = null, check, onsave, onclose }: Props = $props();

	let title = $state('');
	let kind = $state<NewProxy['kind']>('subscription');
	let value = $state('');
	/** После первой попытки замечание держится и исправляется на глазах. */
	let tried = $state(false);

	const draft = $derived<NewProxy>({ title, kind, value });
	const problem = $derived(tried ? (check?.(draft) ?? null) : null);

	function done() {
		tried = true;
		if (!check?.(draft)) onsave(draft);
	}
</script>

<EditDrawer
	title={m.m_proxy_new()}
	ready={!saving && title.trim() !== '' && value.trim() !== ''}
	touched={title !== '' || value !== ''}
	doneLabel={m.common_add()}
	ondone={done}
	{onclose}
>
	<Input label={m.m_proxy_name()} value={title} oninput={(v) => (title = v)} fullWidth autofocus />
	<SegmentedControl
		ariaLabel={m.m_proxy_source()}
		value={kind}
		options={[
			{ value: 'subscription', label: m.m_proxy_kind_subscription() },
			{ value: 'links', label: m.m_proxy_kind_links() },
		]}
		onchange={(next) => {
			kind = next;
			value = '';
			tried = false;
		}}
		fullWidth
	/>
	{#if kind === 'subscription'}
		<Input label={m.m_proxy_url()} value={value} oninput={(v) => (value = v)} autocomplete="off" spellcheck={false} fullWidth />
	{:else}
		<Input label={m.m_proxy_links()} value={value} oninput={(v) => (value = v)} rows={5} autocomplete="off" spellcheck={false} fullWidth />
	{/if}
	{#if problem}<Notice tone="error">{problem}</Notice>{/if}
	{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}
</EditDrawer>
