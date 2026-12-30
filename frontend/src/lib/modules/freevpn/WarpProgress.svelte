<!-- Ход операции: шаги и отмена. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import StateBox from './StateBox.svelte';
	import type { StepId, steps as buildSteps } from './view';

	interface Props {
		steps: ReturnType<typeof buildSteps>;
		title: string;
		/** Отменяется запуск, который показан: к моменту ответа мог начаться другой. */
		runId: number;
		stopping: boolean;
		onstop: (runId: number) => void;
	}

	let { steps, title, runId, stopping, onstop }: Props = $props();

	const TEXT: Record<StepId, () => string> = {
		account: m.m_freevpn_step_account,
		search: m.m_freevpn_step_search,
		masking: m.m_freevpn_step_masking,
		create: m.m_freevpn_step_create,
		swap: m.m_freevpn_step_swap,
	};
</script>

<p class="kv-desc">{title}</p>
<StateBox>
	<ol class="steps">
		{#each steps as step (step.id)}
			<li class={step.state} aria-current={step.state === 'now' ? 'step' : undefined}>{TEXT[step.id]()}</li>
		{/each}
	</ol>
	<Button size="md" loading={stopping} onclick={() => onstop(runId)}>{m.m_freevpn_stop()}</Button>
</StateBox>

<style>
	.steps {
		width: 100%;
		max-width: 330px;
		margin: 0;
		padding: 0;
		list-style: none;
		text-align: left;
	}
	li {
		display: flex;
		align-items: center;
		gap: 10px;
		padding: 5px 0;
	}
	li::before {
		content: '';
		flex: none;
		box-sizing: border-box;
		width: 16px;
		height: 16px;
		border: 2px solid var(--color-border);
		border-radius: 50%;
	}
	.done,
	.now {
		color: var(--color-text-primary);
	}
	.done::before {
		border-color: var(--color-success);
		background: var(--color-success);
		box-shadow: inset 0 0 0 3px var(--color-bg-tertiary);
	}
	.now {
		font-weight: 500;
	}
	.now::before {
		border-color: var(--color-accent);
		border-right-color: transparent;
		animation: turn 1s linear infinite;
	}
	@keyframes turn {
		to {
			transform: rotate(360deg);
		}
	}
	@media (prefers-reduced-motion: reduce) {
		.now::before {
			animation: none;
		}
	}
</style>
