import {
  commands,
  ExtractError,
  Job,
  Result,
  InstallationError,
} from "../../bindings";
import { handleInstallerError } from "../../helpers/installer-error";
import { installerService } from "../installer/api";

export class InstallationApi {
  async startInstallation(job: Job): Promise<Result<string, InstallationError>> {
    const result = await installerService.startTrackedInstall(job, () =>
      commands.dmRunAutomateSetupInstall(job),
    );
    if (result.status === "error") await handleInstallerError(result.error);
    return result;
  }

  async startExtractionDdl(job: Job): Promise<Result<string, ExtractError>> {
    const result = await installerService.startTrackedInstall(job, () =>
      commands.dmExtractAndInstall(job, false),
    );
    if (result.status === "error") await handleInstallerError(result.error);
    return result;
  }
}
