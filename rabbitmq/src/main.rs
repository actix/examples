use std::{collections::VecDeque, env, io, sync::Mutex};

use actix_web::{
    App, HttpResponse, HttpServer, Responder, error, get, middleware::Logger, post, web,
};
use futures_util::StreamExt as _;
use lapin::{
    BasicProperties, Channel, Connection, ConnectionProperties,
    options::{
        BasicAckOptions, BasicConsumeOptions, BasicPublishOptions, ConfirmSelectOptions,
        QueueDeclareOptions,
    },
    types::FieldTable,
};

/// Queue that the publisher writes to and the consumer reads from.
const QUEUE: &str = "actix-example";

/// Number of received messages that are kept in memory.
const MAX_RECEIVED: usize = 20;

/// Most recent messages received by the consumer, oldest first.
#[derive(Default)]
struct Received {
    messages: Mutex<VecDeque<String>>,
}

impl Received {
    fn push(&self, message: String) {
        let mut messages = self.messages.lock().unwrap();

        if messages.len() == MAX_RECEIVED {
            messages.pop_front();
        }

        messages.push_back(message);
    }
}

/// Publishes the request body to the queue and waits for the broker to confirm it.
#[post("/messages")]
async fn publish(channel: web::Data<Channel>, body: String) -> actix_web::Result<impl Responder> {
    let confirmation = channel
        .basic_publish(
            "".into(),
            QUEUE.into(),
            BasicPublishOptions::default(),
            body.as_bytes(),
            BasicProperties::default().with_content_type("text/plain".into()),
        )
        .await
        .map_err(error::ErrorInternalServerError)?
        .await
        .map_err(error::ErrorInternalServerError)?;

    if confirmation.is_nack() {
        return Err(error::ErrorInternalServerError(
            "RabbitMQ did not accept the message.",
        ));
    }

    Ok(HttpResponse::Accepted().finish())
}

/// Lists the most recent messages received by the consumer.
#[get("/messages")]
async fn list_received(received: web::Data<Received>) -> impl Responder {
    let messages = received.messages.lock().unwrap();
    HttpResponse::Ok().json(&*messages)
}

/// Consumes messages from the queue until the consumer is cancelled or the connection closes.
async fn consume(channel: Channel, received: web::Data<Received>) -> lapin::Result<()> {
    let mut consumer = channel
        .basic_consume(
            QUEUE.into(),
            "actix-example-consumer".into(),
            BasicConsumeOptions::default(),
            FieldTable::default(),
        )
        .await?;

    while let Some(delivery) = consumer.next().await {
        let delivery = delivery?;

        let message = String::from_utf8_lossy(&delivery.data).into_owned();
        tracing::info!(%message, "Received message");
        received.push(message);

        delivery.ack(BasicAckOptions::default()).await?;
    }

    Ok(())
}

#[actix_web::main]
async fn main() -> io::Result<()> {
    examples_common::init_standard_logger();

    let addr = env::var("AMQP_ADDR").unwrap_or_else(|_| "amqp://127.0.0.1:5672/%2f".to_owned());

    tracing::info!("Connecting to RabbitMQ at {addr}");

    let connection = Connection::connect(&addr, ConnectionProperties::default())
        .await
        .map_err(io::Error::other)?;

    // Use separate channels for publishing and consuming.
    let publish_channel = connection
        .create_channel()
        .await
        .map_err(io::Error::other)?;
    let consume_channel = connection
        .create_channel()
        .await
        .map_err(io::Error::other)?;

    publish_channel
        .queue_declare(
            QUEUE.into(),
            QueueDeclareOptions::default(),
            FieldTable::default(),
        )
        .await
        .map_err(io::Error::other)?;

    // Ask the broker to confirm each published message.
    publish_channel
        .confirm_select(ConfirmSelectOptions::default())
        .await
        .map_err(io::Error::other)?;

    let received = web::Data::new(Received::default());

    let consumer = actix_web::rt::spawn(consume(consume_channel, received.clone()));

    let publish_channel = web::Data::new(publish_channel);

    tracing::info!("Starting HTTP server at http://localhost:8080");

    HttpServer::new(move || {
        App::new()
            .app_data(publish_channel.clone())
            .app_data(received.clone())
            .service(publish)
            .service(list_received)
            .wrap(Logger::default())
    })
    .workers(2)
    .bind(("127.0.0.1", 8080))?
    .run()
    .await?;

    // Closing the connection cancels the consumer, which ends the consumer task.
    connection
        .close(200, "Server shutting down".into())
        .await
        .map_err(io::Error::other)?;

    match consumer.await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => tracing::warn!("Consumer stopped with an error: {err}"),
        Err(err) => tracing::warn!("Consumer task failed: {err}"),
    }

    Ok(())
}
