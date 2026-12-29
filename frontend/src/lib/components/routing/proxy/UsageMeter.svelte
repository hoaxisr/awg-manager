<!-- Расход подписки: полоса (если предел есть) и слова под ней. -->
<script lang="ts" module>
	export interface Usage {
		/** Доля израсходованного, 0…1; `null` — без предела. */
		share: number | null;
		text: string;
		tone?: 'warn' | 'bad';
	}
</script>

<script lang="ts">
	let { share, text, tone }: Usage = $props();
</script>

{#if share !== null}
	<div class="meter"><i class={tone} style:width="{Math.min(100, share * 100)}%"></i></div>
{/if}
<small class={tone}>{text}</small>

<style>
	.meter {
		height: 6px;
		margin-top: 6px;
		border-radius: var(--radius-sm);
		background: var(--color-bg-tertiary);
		overflow: hidden;
	}

	i {
		display: block;
		height: 100%;
		background: var(--color-accent);
	}

	i.warn {
		background: var(--color-warning);
	}

	i.bad {
		background: var(--color-error);
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	small.warn {
		color: var(--color-warning);
	}

	small.bad {
		color: var(--color-error);
	}
</style>
