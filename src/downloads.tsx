import React, { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { api } from "./api";
import type { DownloadItem } from "./types";

/* ── 全局下载状态 ─────────────────────────────────────────
   后端是「命令 + 事件」两套接口：
   - 命令：download_start / list / cancel / open_folder / clear_done
   - 事件：`download://progress`，payload 为单个 DownloadItem（与列表项同构）
   所以这里以事件为主：首屏拉一次列表，之后按事件增量替换同 id 项。
   浏览器 / 测试环境没有 Tauri 注入，listen 会直接抛错 → 降级成轮询。 */

/** 后端事件名（与 src-tauri/src/download.rs 的 EVENT_PROGRESS 一致） */
const EV_PROGRESS = "download://progress";
/** 事件不可用时的兜底轮询间隔 */
const POLL_MS = 2000;

export type DownloadsCtx = {
  /** 按入队顺序（后端列表顺序） */
  items: DownloadItem[];
  /** null = 还没查过 */
  ffmpeg: boolean | null;
  /** id → item */
  byId: Record<string, DownloadItem>;
  /** `${videoId}-${ep}` → item（与 id 同构，UI 按集查状态更顺手） */
  byEp: Record<string, DownloadItem>;
  /** 入队；返回是否成功（失败原因在 lastError，不抛异常） */
  start: (videoId: number, ep: number, title: string) => Promise<boolean>;
  cancel: (id: string) => Promise<void>;
  openFolder: (id: string) => Promise<void>;
  clearDone: () => Promise<void>;
  /** 进度 0..1；total 为 0 时返回 0 */
  progressOf: (id: string) => number;
  /** 正在跑 + 排队中的数量 */
  activeCount: number;
  /** 最近一次失败原因（安静失败，不抛到渲染层） */
  lastError: string | null;
  /** 重新拉一次列表 */
  refresh: () => Promise<void>;
};

/** 上下文就绪前后都返回完整结构（空实现），避免 UI 方到处判空 */
const EMPTY: DownloadsCtx = {
  items: [],
  ffmpeg: null,
  byId: {},
  byEp: {},
  start: async () => false,
  cancel: async () => {},
  openFolder: async () => {},
  clearDone: async () => {},
  progressOf: () => 0,
  activeCount: 0,
  lastError: null,
  refresh: async () => {},
};

const Ctx = createContext<DownloadsCtx>(EMPTY);
export const useDownloads = () => useContext(Ctx);

/** 统一把任何 thrown 值转成一句人话 */
function msgOf(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  return String(e ?? "未知错误");
}

/** 播放进度：优先字节，其次分片；未知一律 0（不猜） */
export function progressOf(item: DownloadItem): number {
  if (item.status === "done") return 1;
  if (item.total > 0) return Math.max(0, Math.min(1, item.received / item.total));
  if (item.segments_total > 0) return Math.max(0, Math.min(1, item.segments_done / item.segments_total));
  return 0;
}

export function DownloadsProvider({ children }: { children: React.ReactNode }) {
  const [items, setItems] = useState<DownloadItem[]>([]);
  const [ffmpeg, setFfmpeg] = useState<boolean | null>(null);
  const [lastError, setLastError] = useState<string | null>(null);

  /** 组件卸载标记：事件 / 轮询回调里用它丢弃迟到的结果 */
  const alive = useRef(true);
  /** 轮询定时器 + 事件 unlisten */
  const pollTimer = useRef<number | null>(null);
  const unlistenRef = useRef<UnlistenFn | null>(null);

  /** 事件增量：同 id 原地替换（保持入队顺序），新 id 追加到末尾 */
  const mergeItem = useCallback((incoming: DownloadItem) => {
    setItems((prev) => {
      const i = prev.findIndex((x) => x.id === incoming.id);
      if (i < 0) return [...prev, incoming];
      const next = prev.slice();
      next[i] = incoming;
      return next;
    });
  }, []);

  /** 拉全量列表。失败只记 lastError，绝不抛到渲染层 */
  const refresh = useCallback(async () => {
    try {
      const r = await api.downloadList();
      if (!alive.current) return;
      setItems(Array.isArray(r?.items) ? r.items : []);
      setFfmpeg(!!r?.ffmpeg);
      setLastError(null);
    } catch (e) {
      if (alive.current) setLastError(msgOf(e));
    }
  }, []);

  /* 首屏：拉一次列表，然后订阅事件。
     事件订阅失败（浏览器 / 测试环境无 __TAURI_INTERNALS__）→ 降级轮询。 */
  useEffect(() => {
    alive.current = true;
    let disposed = false;

    void refresh();

    const startPolling = () => {
      if (disposed || pollTimer.current !== null) return;
      pollTimer.current = window.setInterval(() => { void refresh(); }, POLL_MS);
    };

    // 没有 Tauri 运行时就直接轮询，省得 listen 抛一次再兜底
    const hasTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
    if (!hasTauri) {
      startPolling();
    } else {
      listen<DownloadItem>(EV_PROGRESS, (ev) => {
        const p = ev.payload;
        if (p && typeof p.id === "string") mergeItem(p);
      })
        .then((un) => {
          // 订阅比卸载更晚返回时，立刻退订，避免泄漏
          if (disposed) { un(); return; }
          unlistenRef.current = un;
        })
        .catch(() => {
          // listen 失败 → 只靠轮询
          startPolling();
          void refresh();
        });
    }

    return () => {
      disposed = true;
      alive.current = false;
      if (pollTimer.current !== null) {
        window.clearInterval(pollTimer.current);
        pollTimer.current = null;
      }
      unlistenRef.current?.();
      unlistenRef.current = null;
    };
  }, [refresh, mergeItem]);

  /* ── 动作：全部安静失败，错误进 lastError ── */

  const start = useCallback(async (videoId: number, ep: number, title: string) => {
    try {
      await api.downloadStart(videoId, ep, title);
      if (alive.current) setLastError(null);
      // 立刻刷新，让 UI 马上看到 queued 项（事件可能要等下一片才来）
      await refresh();
      return true;
    } catch (e) {
      if (alive.current) setLastError(msgOf(e));
      return false;
    }
  }, [refresh]);

  const cancel = useCallback(async (id: string) => {
    try {
      await api.downloadCancel(id);
      setLastError(null);
      await refresh();
    } catch (e) {
      if (alive.current) setLastError(msgOf(e));
    }
  }, [refresh]);

  const openFolder = useCallback(async (id: string) => {
    try {
      await api.downloadOpenFolder(id);
      setLastError(null);
    } catch (e) {
      if (alive.current) setLastError(msgOf(e));
    }
  }, []);

  const clearDone = useCallback(async () => {
    try {
      await api.downloadClearDone();
      setLastError(null);
      await refresh();
    } catch (e) {
      if (alive.current) setLastError(msgOf(e));
    }
  }, [refresh]);

  const progressOfId = useCallback(
    (id: string) => {
      const it = items.find((x) => x.id === id);
      return it ? progressOf(it) : 0;
    },
    [items],
  );

  const byId = useMemo(() => {
    const m: Record<string, DownloadItem> = {};
    items.forEach((it) => { m[it.id] = it; });
    return m;
  }, [items]);

  const byEp = useMemo(() => {
    const m: Record<string, DownloadItem> = {};
    items.forEach((it) => { m[`${it.video_id}-${it.ep}`] = it; });
    return m;
  }, [items]);

  const activeCount = useMemo(
    () => items.filter((it) => it.status === "running" || it.status === "queued").length,
    [items],
  );

  const value = useMemo<DownloadsCtx>(() => ({
    items,
    ffmpeg,
    byId,
    byEp,
    start,
    cancel,
    openFolder,
    clearDone,
    progressOf: progressOfId,
    activeCount,
    lastError,
    refresh,
  }), [items, ffmpeg, byId, byEp, start, cancel, openFolder, clearDone, progressOfId, activeCount, lastError, refresh]);

  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}
