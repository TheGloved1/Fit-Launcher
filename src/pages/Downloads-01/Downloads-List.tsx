
import { Accessor, Component, For } from "solid-js";
import DownloadItem from "./Downloads-Item";
import { Job } from "../../bindings";



const DownloadList: Component<{
    items: Accessor<Job[]>;
    refreshDownloads: () => Promise<void>;
}> = (props) => {
    return (
        <div class="grid grid-cols-1 gap-5">
            <For each={props.items()} keyed={(job) => job.id}>
                {(job) => {
                    return (
                        <div class="bg-popup/80 backdrop-blur-sm rounded-2xl border border-secondary-20/50 hover:border-accent/50 transition-all hover:shadow-xl hover:shadow-accent/10 overflow-hidden">
                            <DownloadItem
                                item={job}
                                refreshDownloads={props.refreshDownloads}
                            />
                        </div>
                    );
                }}
            </For>

        </div>
    );
};

export default DownloadList;
