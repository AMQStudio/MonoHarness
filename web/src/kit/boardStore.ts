// The living Board of each conversation, by `(soul_id, place)`: loaded once per chat, kept here
// so the header dot and the panel show the same items.
import { useCallback, useEffect } from "react";
import { create } from "zustand";
import type { BoardItem, BoardItemInput, BoardItemPatch } from "../api/types";
import { getMonoApiClient } from "./client";

interface BoardState {
  items: Record<string, BoardItem[]>;
  loading: Record<string, boolean>;
}

const useBoardState = create<BoardState>(() => ({ items: {}, loading: {} }));

const keyOf = (soulId: string, place: string) => `${soulId}\u0000${place}`;
const EMPTY: BoardItem[] = [];

function setItems(key: string, next: (was: BoardItem[]) => BoardItem[]) {
  useBoardState.setState((s) => ({ items: { ...s.items, [key]: next(s.items[key] ?? EMPTY) } }));
}

async function load(soulId: string, place: string) {
  const key = keyOf(soulId, place);
  useBoardState.setState((s) => ({ loading: { ...s.loading, [key]: true } }));
  try {
    const items = await getMonoApiClient().listBoard(soulId, place);
    setItems(key, () => items);
  } catch {
    /* the Board stays as it was; the next open loads it again */
  } finally {
    useBoardState.setState((s) => ({ loading: { ...s.loading, [key]: false } }));
  }
}

/** The Board of one conversation and what changes it. Without a soul or place it is empty. */
export function useBoard(soulId: string | undefined, place: string | undefined) {
  const key = soulId && place ? keyOf(soulId, place) : "";
  const items = useBoardState((s) => (key ? s.items[key] ?? EMPTY : EMPTY));
  const loading = useBoardState((s) => Boolean(key && s.loading[key] && !s.items[key]));

  useEffect(() => {
    if (soulId && place) void load(soulId, place);
  }, [soulId, place]);

  const add = useCallback(async (input: BoardItemInput) => {
    if (!soulId || !place) return;
    const item = await getMonoApiClient().createBoardItem(soulId, place, input);
    setItems(keyOf(soulId, place), (was) => [item, ...was]);
  }, [soulId, place]);

  const update = useCallback(async (id: string, patch: BoardItemPatch) => {
    if (!soulId || !place) return;
    const item = await getMonoApiClient().updateBoardItem(soulId, place, id, patch);
    setItems(keyOf(soulId, place), (was) => [item, ...was.filter((x) => x.id !== id)]);
  }, [soulId, place]);

  const remove = useCallback(async (id: string) => {
    if (!soulId || !place) return;
    await getMonoApiClient().deleteBoardItem(soulId, place, id);
    setItems(keyOf(soulId, place), (was) => was.filter((x) => x.id !== id));
  }, [soulId, place]);

  return { items, loading, add, update, remove };
}

/** Refreshes a Board live when a `board.changed` SSE event arrives for a loaded conversation. */
export function refreshBoardIfLoaded(soulId: string, place: string): void {
  const key = keyOf(soulId, place);
  if (Object.hasOwn(useBoardState.getState().items, key)) {
    void load(soulId, place);
  }
}

/** Forgets every loaded Board (tests, sign-out). */
export function resetBoards() {
  useBoardState.setState({ items: {}, loading: {} });
}
