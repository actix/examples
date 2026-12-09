# RabbitMQ

This example publishes messages to a RabbitMQ queue from an Actix Web handler and consumes them in a background task, using [lapin].

At startup the server declares the `actix-example` queue, enables publisher confirms on the publishing channel, and spawns a consumer on a second channel. `POST /messages` publishes the request body and responds once RabbitMQ has confirmed the message. The consumer logs each message it receives, keeps the 20 most recent ones in memory and acknowledges them.

## Prerequisites

A RabbitMQ server listening on `127.0.0.1:5672` with the default `guest` user. For example, using Docker:

```sh
docker run --rm -p 5672:5672 rabbitmq:4
```

Set `AMQP_ADDR` to connect to a different server, e.g. `AMQP_ADDR=amqp://user:password@host:5672/%2f`.

## Usage

```sh
cd rabbitmq
cargo run
```

## Routes

### `POST /messages`

Publishes the request body to the queue. Responds with `202 Accepted` once RabbitMQ has confirmed the message.

```sh
curl -i localhost:8080/messages -d 'Hello, RabbitMQ!'
```

### `GET /messages`

Lists the most recent messages received by the consumer, oldest first.

```sh
curl localhost:8080/messages
# ["Hello, RabbitMQ!"]
```

[lapin]: https://docs.rs/lapin
