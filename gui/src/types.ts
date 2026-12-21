// 与 src-tauri 后端 DTO 一一对应的类型定义。
// 修改后端结构体时同步更新此处。

export interface PlanDto {
  index: number;
  bvid: string;
  cid: number;
  title: string;
  duration: number;
  page: number | null;
  episode: number | null;
}
export interface QualityDto { qn: number; label: string; short: string }
export interface ParseResult {
  bvid: string;
  title: string;
  up_name: string;
  up_uid: number;
  duration: number;
  cover_url: string;
  pubdate: number;
  kind_label: string;
  season_title: string;
  declared_total: number | null;
  truncated: boolean;
  items: PlanDto[];
  qualities: QualityDto[];
  /** 可选的音质档位（码率/杜比/Hi-Res），按音质从高到低排列 */
  audios: QualityDto[];
}
export interface TaskDto {
  id: number;
  title: string;
  bvid: string;
  cid: number;
  kind: string;
  prefer_qn: number;
  prefer_codec: string;
  added_at: string;
  dest: string;
  state: string; // queued | running | paused | done | cancelled | failed
  error: string | null;
  stage: string;
  downloaded: number;
  total: number;
  speed_bps: number;
  fraction: number;
  mux_fraction: number;
}
export interface QrDto { key: string; svg: string }
export interface LoginPollDto { state: string; uid: number; uname: string; is_vip: boolean }
export interface MeDto { logged_in: boolean; uid: number; uname: string; is_vip: boolean; level: number }
export interface SettingItem { key: string; value: string }
export interface SettingsDto { config_path: string; logged_in: boolean; uid: number; items: SettingItem[] }
export interface RecordDto {
  uid: string; upname: string; title: string; pic: string;
  bv: string; path: string; down_date: string; vid: string;
  /** 下载产物的完整路径；旧记录为空时回退为打开目录。 */
  file: string;
}
export interface HistoryListDto { total: number; path: string; records: RecordDto[] }
export interface UpdateInfo {
  current: string; latest: string; has_update: boolean; url: string; notes: string;
}

export type TabKey = "download" | "tasks" | "login" | "settings" | "history" | "tools";
