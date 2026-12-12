import { keepPreviousData, queryOptions } from '@tanstack/react-query';

import { apiClient } from '~/lib/api-client';
import { request } from '~/lib/http';

const REFRESH_MS = 60_000;

export const serviceQueries = {
  all: () => ['services'] as const,
  list: (rangeMs: number) =>
    queryOptions({
      queryKey: [...serviceQueries.all(), 'list', rangeMs],
      queryFn: () => request(apiClient.GET('/v1/services', { params: { query: { since: Date.now() - rangeMs } } })),
      placeholderData: keepPreviousData,
      refetchInterval: REFRESH_MS,
    }),
  map: (rangeMs: number) =>
    queryOptions({
      queryKey: [...serviceQueries.all(), 'map', rangeMs],
      queryFn: () => request(apiClient.GET('/v1/service-map', { params: { query: { since: Date.now() - rangeMs } } })),
      placeholderData: keepPreviousData,
      refetchInterval: REFRESH_MS,
    }),
  detail: (service: string, rangeMs: number) =>
    queryOptions({
      queryKey: [...serviceQueries.all(), 'detail', service, rangeMs],
      queryFn: () =>
        request(
          apiClient.GET('/v1/services/{service}', {
            params: { path: { service }, query: { since: Date.now() - rangeMs } },
          })
        ),
      placeholderData: keepPreviousData,
      refetchInterval: REFRESH_MS,
    }),
};
