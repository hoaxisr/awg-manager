<!-- Стрелки порядка строки. -->
<script lang="ts" module>
	/** Фокус едет вместе со строкой; стрелка у края недоступна — остаётся соседняя. */
	export function focusMoved(row: Element | undefined, by: -1 | 1): void {
		const [up, down] = row?.querySelectorAll<HTMLButtonElement>('.move button') ?? [];
		const [same, other] = by < 0 ? [up, down] : [down, up];
		(same.disabled ? other : same).focus();
	}
</script>

<script lang="ts">
	import { ArrowDown, ArrowUp } from 'lucide-svelte';
	import { IconButton } from '$lib/components/ui';

	interface Props {
		up: string;
		down: string;
		first: boolean;
		last: boolean;
		onmove: (by: -1 | 1) => void;
	}

	let { up, down, first, last, onmove }: Props = $props();
</script>

<span class="move">
	<IconButton size="md" ariaLabel={up} disabled={first} onclick={() => onmove(-1)}><ArrowUp aria-hidden="true" /></IconButton>
	<IconButton size="md" ariaLabel={down} disabled={last} onclick={() => onmove(1)}><ArrowDown aria-hidden="true" /></IconButton>
</span>

<style>
	.move {
		white-space: nowrap;
	}
</style>
