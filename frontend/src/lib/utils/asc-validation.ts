import type { ASCParams, ASCParamsExtended } from '$lib/types';

export function isExtendedASCParams(params: ASCParams): params is ASCParamsExtended {
	return 's3' in params;
}
