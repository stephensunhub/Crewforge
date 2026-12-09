import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { FileContent, Listing, AutoDetail, ChatDetail, CostGroup, UsageFilter, UsageOverview, UsagePageData, Company, Docs, Detail, Domain, ModelsPage, Overview, PreparationDetail, Project, Settings, SettingsPage, Summary } from "./types";

export const api = {
  overview: () => invoke<Overview>("studio_overview"),
  createCompany: (name: string, description: string) => invoke<Company>("studio_create_company", { name, description }),
  standards: (companyId: string) => invoke<string>("studio_standards", { companyId }),
  setStandards: (companyId: string, content: string) => invoke<void>("studio_set_standards", { companyId, content }),
  createProject: (companyId: string, name: string, description: string, path: string) =>
    invoke<Project>("studio_create_project", { companyId, name, description, path }),
  requirements: (projectId: string) => invoke<Summary[]>("studio_requirements", { projectId }),
  requirement: (projectId: string, requirement: string) => invoke<Detail>("studio_requirement", { projectId, requirement }),
  createRequirement: (projectId: string, name: string, level: string, goal: string) =>
    invoke<Summary>("studio_create_requirement", { projectId, name, level, goal }),
  advance: (projectId: string, requirement: string) => invoke<void>("studio_advance", { projectId, requirement }),
  approve: (projectId: string, requirement: string) => invoke<void>("studio_approve", { projectId, requirement }),
  revise: (projectId: string, requirement: string, role: string, comment: string) =>
    invoke<void>("studio_revise", { projectId, requirement, role, comment }),
  implement: (projectId: string, requirement: string) => invoke<void>("studio_implement", { projectId, requirement }),
  accept: (projectId: string, requirement: string) => invoke<void>("studio_accept", { projectId, requirement }),
  unblock: (projectId: string, requirement: string, role: string, comment: string) =>
    invoke<void>("studio_unblock", { projectId, requirement, role, comment }),
  preparation: (projectId: string) => invoke<PreparationDetail>("studio_preparation", { projectId }),
  discuss: (projectId: string, message: string) => invoke<void>("studio_discuss", { projectId, message }),
  confirm: (projectId: string) => invoke<void>("studio_confirm", { projectId }),
  auto: (projectId: string) => invoke<AutoDetail>("studio_auto", { projectId }),
  setAuto: (projectId: string, enabled: boolean, maxCalls: number) => invoke<void>("studio_set_auto", { projectId, enabled, maxCalls }),
  files: (projectId: string, workspace: string) => invoke<Listing>("studio_files", { projectId, workspace }),
  file: (projectId: string, workspace: string, path: string) => invoke<FileContent>("studio_file", { projectId, workspace, path }),
  reveal: (projectId: string, workspace: string, path: string) => invoke<void>("studio_reveal", { projectId, workspace, path }),
  docs: (projectId: string) => invoke<Docs>("studio_docs", { projectId }),
  chat: (projectId: string) => invoke<ChatDetail>("studio_chat", { projectId }),
  chatSend: (projectId: string, message: string) => invoke<void>("studio_chat_send", { projectId, message }),
  chatAccept: (projectId: string) => invoke<void>("studio_chat_accept", { projectId }),
  chatClose: (projectId: string) => invoke<void>("studio_chat_close", { projectId }),
  chatConvert: (projectId: string, name: string) => invoke<Summary>("studio_chat_convert", { projectId, name }),
  respondApproval: (id: string, allow: boolean) => invoke<void>("studio_respond_approval", { id, allow }),
  models: () => invoke<ModelsPage>("studio_models"),
  setRole: (role: string, engine: string, model: string) => invoke<void>("studio_set_role", { role, engine, model }),
  setEngineEnabled: (provider: string, enabled: boolean) => invoke<void>("studio_set_engine_enabled", { provider, enabled }),
  addModel: (provider: string, modelId: string, label: string) => invoke<void>("studio_add_model", { provider, modelId, label }),
  setModelEnabled: (provider: string, modelId: string, enabled: boolean) => invoke<void>("studio_set_model_enabled", { provider, modelId, enabled }),
  removeModel: (provider: string, modelId: string) => invoke<void>("studio_remove_model", { provider, modelId }),
  setCopilotProgram: (path: string) => invoke<void>("studio_set_copilot_program", { path }),
  discoverCopilotModels: () => invoke<number>("studio_discover_copilot_models"),
  installCopilot: () => invoke<string>("studio_install_copilot"),
  settings: () => invoke<SettingsPage>("studio_settings"),
  saveLimits: (s: Settings) =>
    invoke<void>("studio_save_limits", { concurrency: s.concurrency, silenceMinutes: s.silence_minutes, pauseAtPercent: s.pause_at_percent, paused: s.paused, keepAwake: s.keep_awake }),
  checkDomain: (domain: string) => invoke<Domain>("studio_check_domain", { domain }),
  addDomain: (domain: string) => invoke<void>("studio_add_domain", { domain }),
  removeDomain: (domain: string) => invoke<void>("studio_remove_domain", { domain }),
  usageOverview: (filter: UsageFilter) => invoke<UsageOverview>("usage_overview", { filter, tzOffsetMinutes: -new Date().getTimezoneOffset() }),
  usageStats: (filter: UsageFilter, dim: string) => invoke<CostGroup[]>("usage_stats", { filter, dim }),
  usageCalls: (filter: UsageFilter, page: number, pageSize: number) => invoke<UsagePageData>("usage_calls", { filter, page, pageSize }),
  onChanged: (handler: () => void) => listen("studio://changed", handler),
};
