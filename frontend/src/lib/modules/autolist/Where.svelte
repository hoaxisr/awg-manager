<!-- Куда отправлять и что делать с найденным: одни и те же поля при первом входе и в «Настройках». -->
<script lang="ts">
	import { LoadError } from '$lib/components/layout';
	import Notice from '$lib/components/routing/Notice.svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Button, Dropdown } from '$lib/components/ui';
	import RadioRows from '$lib/components/ui/RadioRows.svelte';
	import { m } from '$lib/i18n';
	import type { Loaded } from '$lib/utils/loaded.svelte';
	import type { Mode, Way } from './api';
	import { exitOptions, noExits } from './words';

	interface Props {
		way: Loaded<Way>;
		target: string;
		mode: Mode;
		/** Сколько сайтов в час добавляется без вопроса. */
		limit: number;
		first?: boolean;
		disabled?: boolean;
		ontarget: (key: string) => void;
		onmode: (mode: Mode) => void;
	}

	let { way, target, mode, limit, first = false, disabled = false, ontarget, onmode }: Props = $props();

	const options = $derived(way.data ? exitOptions(way.data) : []);
</script>

<PageCard id="autolist-where" title={m.m_autolist_where()} desc={m.m_autolist_where_desc()}>
	{#if way.data}
		{#if noExits(way.data)}
			<Notice tone="warn" text={m.m_autolist_no_exits_text()}>
				{m.m_autolist_no_exits()}
				{#snippet actions()}<Button size="md" href="/tunnels">{m.m_autolist_to_tunnels()}</Button>{/snippet}
			</Notice>
		{/if}
		{#if options.length}
			<div class="field">
				<Dropdown label={m.m_autolist_exit()} value={target} {options} {disabled} fullWidth hint={first ? m.m_autolist_where_first() : undefined} onchange={ontarget} />
			</div>
		{/if}
		{#if !first}
			<p class="kv-desc rule">{m.m_autolist_same_rule()} <a class="kv-link" href="/engine/shoes">{m.m_autolist_same_rule_link()}</a></p>
		{/if}
	{:else if way.error}
		<div class="field"><LoadError title={m.m_autolist_way_failed()} error={way.error} onretry={() => way.reload()} /></div>
	{/if}
</PageCard>
<PageCard id="autolist-mode" title={m.m_autolist_mode()}>
	<RadioRows
		label={m.m_autolist_mode()}
		value={mode}
		{disabled}
		onchange={onmode}
		rows={[
			{ value: 'ask', label: m.m_autolist_ask(), note: m.m_autolist_ask_note() },
			{ value: 'add', label: m.m_autolist_add_now(), note: m.m_autolist_add_now_note({ count: limit }) },
		]}
	/>
	{#if mode === 'add'}
		<Notice tone="warn" text={first ? m.m_autolist_add_now_risk_first() : m.m_autolist_add_now_risk()}>{m.m_autolist_add_now_warn()}</Notice>
	{/if}
</PageCard>

<style>
	.field {
		margin-top: 16px;
	}

	.rule {
		margin: 10px 0 0;
	}

	.rule .kv-link {
		font-size: inherit;
	}
</style>
