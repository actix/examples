use std::{collections::VecDeque, env, sync::Mutex, time::Duration};

use actix_sse::{Data, Event, Sse};
use actix_web::{
    App, HttpResponse, HttpServer, Responder, error, get, middleware::Logger, post, web,
};
use err_report::Report;
use eyre::WrapErr as _;
use futures_util::StreamExt as _;
use lapin::{
    BasicProperties, Channel, Connection, ConnectionProperties,
    options::{
        BasicAckOptions, BasicConsumeOptions, BasicPublishOptions, ConfirmSelectOptions,
        QueueDeclareOptions,
    },
    types::FieldTable,
};
use tokio::sync::broadcast;
use tokio_stream::wrappers::{BroadcastStream, errors::BroadcastStreamRecvError};

/// Queue that the publisher writes to and the consumer reads from.
const QUEUE: &str = "actix-example";

/// Number of received messages that are kept in memory.
const MAX_RECEIVED: usize = 20;

/// Most recent messages received by the consumer, oldest first, plus a live broadcast channel.
struct Received {
    messages: Mutex<VecDeque<String>>,
    events: broadcast::Sender<String>,
}

impl Default for Received {
    fn default() -> Self {
        let (events, _) = broadcast::channel(MAX_RECEIVED);

        Self {
            messages: Mutex::new(VecDeque::new()),
            events,
        }
    }
}

impl Received {
    fn push(&self, message: String) {
        let mut messages = self.messages.lock().unwrap();

        if messages.len() == MAX_RECEIVED {
            messages.pop_front();
        }

        messages.push_back(message.clone());
        drop(messages);

        let _ = self.events.send(message);
    }

    fn subscribe(&self) -> broadcast::Receiver<String> {
        self.events.subscribe()
    }
}

/// Publishes the request body to the queue and waits for the broker to confirm it.
#[post("/messages")]
async fn publish(
    web::ThinData(channel): web::ThinData<Channel>,
    body: String,
) -> actix_web::Result<impl Responder> {
    let confirmation = channel
        .basic_publish(
            "".into(),
            QUEUE.into(),
            BasicPublishOptions::default(),
            body.as_bytes(),
            BasicProperties::default().with_content_type("text/plain".into()),
        )
        .await
        .map_err(|err| {
            tracing::error!(error = %Report::new(&err), "Failed to publish message");
            error::ErrorInternalServerError("Failed to publish message")
        })?
        .await
        .map_err(|err| {
            tracing::error!(error = %Report::new(&err), "Failed to confirm published message");
            error::ErrorInternalServerError("Failed to confirm published message")
        })?;

    if confirmation.is_nack() {
        return Err(error::ErrorInternalServerError(
            "RabbitMQ did not accept the message",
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

/// Streams messages as the consumer receives them using Server-Sent Events (SSE).
#[get("/messages/stream")]
async fn stream_received(received: web::Data<Received>) -> impl Responder {
    let stream = BroadcastStream::new(received.subscribe()).filter_map(|result| async move {
        match result {
            Ok(message) => Some(Event::Data(Data::new(message))),
            Err(BroadcastStreamRecvError::Lagged(skipped)) => {
                tracing::warn!(skipped, "SSE client lagged behind broadcast channel");
                None
            }
        }
    });

    Sse::from_infallible_stream(stream).with_keep_alive(Duration::from_secs(15))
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

#[tokio::main(flavor = "local")]
async fn main() -> eyre::Result<()> {
    color_eyre::install()?;
    examples_common::init_standard_logger();

    let addr = env::var("AMQP_ADDR").unwrap_or_else(|_| "amqp://127.0.0.1:5672/%2f".to_owned());

    tracing::info!("Connecting to RabbitMQ at {addr}");

    let connection = Connection::connect(&addr, ConnectionProperties::default())
        .await
        .wrap_err("Failed to connect to RabbitMQ")?;

    // Use separate channels for publishing and consuming.
    let publish_channel = connection
        .create_channel()
        .await
        .wrap_err("Failed to create publish channel")?;

    let consume_channel = connection
        .create_channel()
        .await
        .wrap_err("Failed to create consume channel")?;

    publish_channel
        .queue_declare(
            QUEUE.into(),
            QueueDeclareOptions {
                durable: true,
                ..Default::default()
            },
            FieldTable::default(),
        )
        .await
        .wrap_err("Failed to declare queue")?;

    // Ask the broker to confirm each published message.
    publish_channel
        .confirm_select(ConfirmSelectOptions::default())
        .await
        .wrap_err("Failed to enable publisher confirms")?;

    let received = web::Data::new(Received::default());

    let consumer = tokio::spawn(consume(consume_channel, received.clone()));

    tracing::info!("Starting HTTP server at http://localhost:8080");

    HttpServer::new(move || {
        App::new()
            .app_data(web::ThinData(publish_channel.clone()))
            .app_data(received.clone())
            .service(publish)
            .service(list_received)
            .service(stream_received)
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
        .wrap_err("Failed to close RabbitMQ connection")?;

    match consumer.await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            tracing::warn!(error = %Report::new(&err), "Consumer stopped with an error");
        }
        Err(err) => {
            tracing::warn!(error = %Report::new(&err), "Consumer task failed");
        }
    }

    Ok(())
}
