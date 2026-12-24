pub mod audio {
    tonic::include_proto!("alia.audio");

    /// UploadAudio metadata binding a PCM stream to its preceding PlayAudio request.
    pub const PLAYBACK_REQUEST_ID_HEADER: &str = "x-alia-playback-request-id";
}

pub mod binding {
    tonic::include_proto!("alia.binding");
}

pub mod expression {
    tonic::include_proto!("alia.expression");
}

pub mod plugin {
    tonic::include_proto!("alia.plugin");
}

pub mod settings {
    tonic::include_proto!("alia.settings");
}

pub mod sensor {
    tonic::include_proto!("alia.sensor");
}
