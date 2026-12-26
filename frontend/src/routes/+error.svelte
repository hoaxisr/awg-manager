<script lang="ts">
	import { page } from '$app/state';
	import { PageProblem } from '$lib/components/layout';
</script>

<!-- «Internal Error» kit ставит сам, когда причина ему неизвестна: человеку она ничего не говорит. -->
<PageProblem status={page.status} message={page.error?.message === 'Internal Error' ? undefined : page.error?.message} />
