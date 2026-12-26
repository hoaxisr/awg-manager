<script lang="ts">
	import type { ComponentProps } from 'svelte';
	import { Button } from '$lib/components/ui';

	/** `danger` — как у кнопок шапки (`ctx.header`): контуром. */
	interface Props extends Omit<ComponentProps<typeof Button>, 'children' | 'variant'> {
		label?: string;
		variant?: 'primary' | 'danger' | 'link' | 'link-danger';
	}

	let { label = '', variant, ...rest }: Props = $props();
</script>

<Button variant={variant === 'danger' ? 'outline-danger' : (variant ?? 'secondary')} size="md" {...rest}>{label}</Button>
