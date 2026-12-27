use caldir_core::{Caldir, Calendar, Connection, DateRange, Remote, RemoteConfigParams};
use std::path::PathBuf;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let folder = PathBuf::from(std::env::args_os().nth(1).unwrap());
    let app = Caldir::load_from(folder.join("fixture.toml")).unwrap();
    let provider = app.provider(&"blood-fixture".into()).unwrap().clone();
    let remote = Remote::new(provider, RemoteConfigParams::new());
    let mut connection = Connection::new(Calendar::load(&folder).unwrap(), remote);
    let range = DateRange {
        from: Some("1970-01-01T00:00:00Z".parse().unwrap()),
        to: Some("2100-01-01T00:00:00Z".parse().unwrap()),
    };
    let diff = connection.diff(&range).await.unwrap();
    println!("{}", diff.incoming().len());
}
