<!-- Последние проверки: столбец — проверка, справа — новые. Кроме цвета различаются высотой, меткой и словами. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { formatMs } from '$lib/utils/format';
	import type { CheckEntry } from '$lib/api/tunnels';
	import { percent, SLOTS, stats, strip, summary } from '$lib/utils/checks';

	interface Props {
		entries: CheckEntry[];
		locale: string;
		/** В таблице: одни столбцы. */
		compact?: boolean;
		/** Одни столбцы и без проверок — пустая лента. */
		blank?: boolean;
	}

	let { entries, locale, compact = false, blank = false }: Props = $props();

	const uid = $props.id();
	const bars = $derived(strip(entries, locale));
	const total = $derived(stats(entries));

	/** Проверка под указателем или выбранная стрелками. */
	let picked = $state<number | null>(null);
	const at = $derived.by(() => {
		const i = bars.findIndex((b) => b.key === picked);
		return i < 0 ? bars.length - 1 : i;
	});
	const shown = $derived(bars.find((b) => b.key === picked));

	/** Палец отрывается сразу после касания: выбранное им остаётся, пока не коснутся другого места. Прокрутка — не касание. */
	function onpointerleave(e: PointerEvent): void {
		if (e.pointerType !== 'touch') picked = null;
	}

	function onkeydown(e: KeyboardEvent): void {
		const to = { ArrowLeft: at - 1, ArrowDown: at - 1, ArrowRight: at + 1, ArrowUp: at + 1, Home: 0, End: bars.length - 1 }[e.key];
		if (to === undefined) return;
		e.preventDefault();
		picked = bars[Math.min(Math.max(to, 0), bars.length - 1)].key;
	}
</script>

{#snippet columns()}
	{#each { length: SLOTS - bars.length }, i (i)}<i></i>{/each}
	{#each bars as bar (bar.key)}
		<!-- svelte-ignore a11y_no_static_element_interactions (то же с клавиатуры — стрелками) -->
		<i
			class={bar.kind}
			class:changed={bar.serverChanged}
			class:picked={bar.key === picked}
			title={compact ? bar.text : undefined}
			onpointerenter={compact ? undefined : () => (picked = bar.key)}
		>
			<b style:height="{bar.height}%"></b>
		</i>
	{/each}
{/snippet}

{#if compact && (total || blank)}
	{@const said = total ? summary(total, locale) : m.tunnel_strip_empty()}
	<div class="bars compact" role="img" title={said} aria-label={said}>{@render columns()}</div>
{:else if total}
	<div class="checks">
		<div class="caption">
			<span id="{uid}-name">{m.tunnel_strip_title()}</span>
			{#if shown}
				<span class="now">{shown.text}</span>
			{:else}
				<span>
					<b>{percent(total.okPct, locale)}</b> {m.tunnel_strip_successful()}
					{#if total.avg > 0}· {m.tunnel_strip_average()} <b>{formatMs(total.avg)}</b>{/if}
				</span>
			{/if}
		</div>
		<p id="{uid}-summary" class="sr-only">{summary(total, locale)}</p>
		<div
			class="bars"
			role="slider"
			tabindex="0"
			aria-readonly="true"
			aria-labelledby="{uid}-name"
			aria-describedby="{uid}-summary"
			aria-valuemin={1}
			aria-valuemax={bars.length}
			aria-valuenow={at + 1}
			aria-valuetext={bars[at].text}
			{onkeydown}
			onfocus={() => (picked ??= bars[at].key)}
			onblur={() => (picked = null)}
			{onpointerleave}
			onpointercancel={() => (picked = null)}
		>
			{@render columns()}
		</div>
		<div class="strip-legend" aria-hidden="true">
			<span class="ok">{m.tunnel_check_ok()}</span>
			<span class="slow">{m.tunnel_strip_slow()}</span>
			<span class="fail">{m.tunnel_strip_fail()}</span>
			<span class="changed">{m.tunnel_check_server_changed()}</span>
		</div>
	</div>
{/if}

<style>
	.checks {
		max-width: 560px;
		margin-top: 18px;
	}
	.ok {
		--tone: var(--ndwu-color-green-60);
	}
	.slow {
		--tone: var(--ndwu-color-yellow-30);
	}
	.fail {
		--tone: var(--color-error);
	}
	.changed:not(.fail) {
		--tone: var(--color-accent);
	}
	.caption {
		display: flex;
		flex-wrap: wrap;
		justify-content: space-between;
		gap: 2px 12px;
		margin-bottom: 6px;
		font-size: 13px;
		color: var(--color-text-muted);
	}
	.caption b {
		font-weight: 500;
		color: var(--color-text-primary);
	}
	.now {
		text-align: right;
		color: var(--color-text-primary);
	}
	.bars {
		display: grid;
		grid-template-columns: repeat(20, minmax(0, 1fr));
		gap: 4px;
		height: 32px;
	}
	.compact {
		width: 112px;
		height: 20px;
		gap: 2px;
	}
	.bars:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 3px;
		border-radius: var(--radius-xs);
	}
	i {
		position: relative;
		display: flex;
		align-items: flex-end;
		overflow: hidden;
		border-radius: var(--radius-xs);
		background: var(--color-bg-hover);
	}
	.compact i {
		border-radius: var(--radius-xs);
	}
	i b {
		width: 100%;
		border-radius: inherit;
		background: var(--tone);
	}
	/* Новый сервер — и метка сверху: видна и там, где цвет не различить. */
	i.changed::after {
		content: '';
		position: absolute;
		inset: 0 0 auto;
		height: 3px;
		background: var(--color-accent);
	}
	i.picked {
		box-shadow: 0 0 0 2px var(--color-text-muted);
	}
	.strip-legend {
		display: flex;
		flex-wrap: wrap;
		gap: 4px 16px;
		margin-top: 8px;
		font-size: 12px;
		color: var(--color-text-muted);
	}
	.strip-legend span::before {
		content: '';
		display: inline-block;
		width: 8px;
		height: 8px;
		margin-right: 6px;
		border-radius: var(--radius-xs);
		background: var(--tone);
	}
</style>
