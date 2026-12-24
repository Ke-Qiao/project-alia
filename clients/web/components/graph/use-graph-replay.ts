import { useState } from 'react';

import { getGraphReplay, listGraphTurns } from '@/lib/api/generated';
import { firstWhere } from '@/lib/collections';
import { useData } from '@/lib/data';

export function useGraphReplay() {
  const [turn, setTurn] = useState('');
  const turns = useData(listGraphTurns, {});
  const row = firstWhere(turns.data ?? [], item => item.turn_id === turn) ?? turns.data?.[0];
  const replay = useData(getGraphReplay, row ? { path: { session: row.session_id, turn: row.turn_id } } : null);
  return { turns, row, replay, setTurn };
}
