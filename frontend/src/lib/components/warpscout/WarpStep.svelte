<!-- Шаг страницы: номер, название и итог одной строкой; развёрнутый показывает содержимое. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Check } from 'lucide-svelte';
	import { m } from '$lib/i18n';

	interface Props {
		n: number;
		title: string;
		/** todo — ещё рано или необязательно. */
		state: 'done' | 'current' | 'todo';
		/** Итог или ожидание; виден у свёрнутого шага. */
		summary: string;
		open: boolean;
		/** Подпись ссылки, которая разворачивает шаг; без неё шаг не раскрывается. */
		openLabel?: string;
		ontoggle: () => void;
		/** Действие свёрнутого шага. */
		actions?: Snippet;
		children: Snippet;
	}

	let { n, title, state, summary, open, openLabel, ontoggle, actions, children }: Props = $props();

	const bodyId = $derived(`free-vpn-step-${n}`);
</script>

<section class="step" aria-current={state === 'current' ? 'step' : undefined}>
	<div class="step-head">
		{#if state === 'done'}
			<span class="step-num done" role="img" aria-label={m.freevpn_step_done()}><Check size={14} aria-hidden="true" /></span>
		{:else}
			<span class="step-num" class:current={state === 'current'}>{n}</span>
		{/if}
		<!-- Фокус сюда ставит страница, когда нажатая кнопка исчезла (WarpSteps). -->
		<h2 class="kv-title" tabindex="-1">{title}</h2>
		{#if !open}<span class="step-summary">{summary}</span>{/if}
		<div class="step-tools">
			{#if !open}{@render actions?.()}{/if}
			{#if openLabel}
				<button type="button" class="kv-link" aria-expanded={open} aria-controls={bodyId} aria-label="{open ? m.freevpn_step_collapse() : openLabel}: {title}" onclick={ontoggle}>
					{open ? m.freevpn_step_collapse() : openLabel}
				</button>
			{/if}
		</div>
	</div>
	<div class="step-body" id={bodyId} hidden={!open}>{#if open}{@render children()}{/if}</div>
</section>

<style>
	.step {
		padding: 12px 0;
		border-bottom: 1px solid var(--color-border);
	}
	.step:last-child {
		border-bottom: 0;
	}
	.step-head {
		display: grid;
		grid-template-columns: 26px auto minmax(0, 1fr) auto;
		align-items: center;
		gap: 4px 10px;
		min-height: 32px;
	}
	.step-num {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 26px;
		height: 26px;
		border: 1px solid var(--color-border);
		border-radius: 50%;
		font-size: 13px;
		font-weight: 600;
		color: var(--color-text-muted);
	}
	.step-num.current {
		border-color: var(--color-accent);
		background: var(--color-accent);
		color: var(--color-accent-contrast);
	}
	.step-num.done {
		border-color: var(--color-success);
		color: var(--color-success);
	}
	.step-summary {
		grid-column: 3;
		min-width: 0;
		overflow-wrap: anywhere;
		font-size: 14px;
		color: var(--color-text-secondary);
	}
	.step-tools {
		grid-column: 4;
		display: flex;
		align-items: center;
		justify-content: flex-end;
		gap: 8px 16px;
		white-space: nowrap;
	}
	/* Ссылка — на одной линии с кнопками при их высоте для касания. */
	.step-tools > :global(a) {
		display: inline-flex;
		align-items: center;
	}
	.step-body {
		padding: 4px 0 8px 36px;
	}
	/* Телефон: итог — под названием, содержимое — на всю ширину. */
	@media (max-width: 760px) {
		.step-head {
			grid-template-columns: 26px minmax(0, 1fr) auto;
		}
		.step-summary {
			grid-row: 2;
			grid-column: 2 / -1;
		}
		.step-tools {
			grid-column: 3;
		}
		.step-body {
			padding-left: 0;
		}
	}
</style>
