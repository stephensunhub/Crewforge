import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Company, Detail, Overview, Project, Summary } from "./types";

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
  respondApproval: (id: string, allow: boolean) => invoke<void>("studio_respond_approval", { id, allow }),
  onChanged: (handler: () => void) => listen("studio://changed", handler),
};
