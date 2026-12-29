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
	import { Meter } from '$lib/components/ui';

	let { share, text, tone }: Usage = $props();
</script>

{#if share !== null}
	<div class="meter"><Meter {share} {tone} /></div>
{/if}
<small class={tone}>{text}</small>

<style>
	.meter {
		margin-top: 6px;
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
