use std::env;

use aws_config::{BehaviorVersion, meta::region::RegionProviderChain};

use aws_sdk_s3::{Client, config::Region};

pub async fn create_s3_client() -> Result<Client, Box<dyn std::error::Error + Send + Sync>> {
    let profile_name = env::var("AWS_PROFILE")?;
    let region = env::var("AWS_REGION")?;
    let endpoint_url = env::var("S3_ENDPOINT")?;

    let region_provider = RegionProviderChain::first_try(Region::new(region));

    let shared_config = aws_config::defaults(BehaviorVersion::latest())
        .profile_name(profile_name)
        .region(region_provider)
        .endpoint_url(endpoint_url)
        .load()
        .await;

    let s3_config = aws_sdk_s3::config::Builder::from(&shared_config)
        .force_path_style(true)
        .build();

    Ok(Client::from_conf(s3_config))
}

pub async fn verify_bucket(
    client: &Client,
    bucket: &str,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    client.head_bucket().bucket(bucket).send().await?;

    Ok(())
}
