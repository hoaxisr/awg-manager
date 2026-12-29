<!-- Полоса доли: заполнение слева. Для чтения с экрана скрыта — число рядом пишет вызывающий. -->
<script lang="ts">
	interface Props {
		/** 0…1; больше — полная. */
		share: number;
		tone?: 'warn' | 'bad';
		height?: number;
	}

	let { share, tone, height = 6 }: Props = $props();
</script>

<span class="meter" style:height="{height}px" aria-hidden="true"><i class={tone} style:width="{Math.min(100, Math.max(0, share * 100))}%"></i></span>

<style>
	.meter {
		display: block;
		border-radius: 1px;
		background: var(--color-bg-hover);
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
</style>
