import type { DragEvent } from "react";
import { useCallback, useRef, useState } from "react";

export type TabDropPosition = "before" | "after";

export interface TabDropTarget {
  id: string;
  position: TabDropPosition;
}

export interface TabDragProps {
  draggable: true;
  onDragStart: (event: DragEvent<HTMLElement>) => void;
  onDragOver: (event: DragEvent<HTMLElement>) => void;
  onDrop: (event: DragEvent<HTMLElement>) => void;
  onDragEnd: () => void;
}

export function useTabDragReorder(
  onReorder: (
    draggedId: string,
    targetId: string,
    position: TabDropPosition,
  ) => void,
) {
  const [draggingId, setDraggingId] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<TabDropTarget | null>(null);
  const draggingIdRef = useRef<string | null>(null);
  const dropTargetRef = useRef<TabDropTarget | null>(null);

  const clearDragState = useCallback(() => {
    draggingIdRef.current = null;
    dropTargetRef.current = null;
    setDraggingId(null);
    setDropTarget(null);
  }, []);

  const setDrop = useCallback((next: TabDropTarget | null) => {
    const current = dropTargetRef.current;
    if (current?.id === next?.id && current?.position === next?.position)
      return;
    dropTargetRef.current = next;
    setDropTarget(next);
  }, []);

  const getTabDragProps = useCallback(
    (id: string): TabDragProps => ({
      draggable: true,
      onDragStart: (event) => {
        draggingIdRef.current = id;
        setDraggingId(id);
        event.dataTransfer.effectAllowed = "move";
        event.dataTransfer.setData("text/plain", id);
      },
      onDragOver: (event) => {
        event.stopPropagation();
        const sourceId = draggingIdRef.current;
        if (!sourceId || sourceId === id) {
          setDrop(null);
          return;
        }
        event.preventDefault();
        event.dataTransfer.dropEffect = "move";
        const rect = event.currentTarget.getBoundingClientRect();
        const position: TabDropPosition =
          event.clientX < rect.left + rect.width / 2 ? "before" : "after";
        setDrop({ id, position });
      },
      onDrop: (event) => {
        event.stopPropagation();
        event.preventDefault();
        const sourceId =
          draggingIdRef.current || event.dataTransfer.getData("text/plain");
        const target = dropTargetRef.current;
        clearDragState();
        if (!sourceId || sourceId === id) return;
        const rect = event.currentTarget.getBoundingClientRect();
        const position: TabDropPosition =
          target?.id === id
            ? target.position
            : event.clientX < rect.left + rect.width / 2
              ? "before"
              : "after";
        onReorder(sourceId, id, position);
      },
      onDragEnd: clearDragState,
    }),
    [clearDragState, onReorder, setDrop],
  );

  const getContainerDragProps = useCallback(
    (lastId: string | null): Pick<TabDragProps, "onDragOver" | "onDrop"> => ({
      onDragOver: (event) => {
        const sourceId = draggingIdRef.current;
        if (!sourceId || !lastId || sourceId === lastId) {
          setDrop(null);
          return;
        }
        event.preventDefault();
        event.dataTransfer.dropEffect = "move";
        setDrop({ id: lastId, position: "after" });
      },
      onDrop: (event) => {
        event.preventDefault();
        const sourceId =
          draggingIdRef.current || event.dataTransfer.getData("text/plain");
        const target = dropTargetRef.current;
        clearDragState();
        if (!sourceId || !lastId || sourceId === lastId) return;
        const position: TabDropPosition =
          target?.id === lastId ? target.position : "after";
        onReorder(sourceId, lastId, position);
      },
    }),
    [clearDragState, onReorder, setDrop],
  );

  return { draggingId, dropTarget, getTabDragProps, getContainerDragProps };
}

export function moveItem<T>(
  items: readonly T[],
  draggedIndex: number,
  targetIndex: number,
  position: TabDropPosition,
): T[] {
  if (
    draggedIndex === -1 ||
    targetIndex === -1 ||
    draggedIndex === targetIndex
  ) {
    return items.slice();
  }
  const next = items.slice();
  const [moved] = next.splice(draggedIndex, 1);
  let insertAt = targetIndex;
  if (draggedIndex < targetIndex) insertAt -= 1;
  if (position === "after") insertAt += 1;
  insertAt = Math.max(0, Math.min(insertAt, next.length));
  next.splice(insertAt, 0, moved);
  return next;
}
