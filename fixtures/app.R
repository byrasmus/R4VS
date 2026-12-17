library(shiny)

shinyApp(
  ui = fluidPage(
    titlePanel("Shiny session check"),
    sliderInput("people", "People", min = 1, max = 10, value = 3),
    textOutput("total")
  ),
  server = function(input, output, session) {
    output$total <- renderText(sprintf("%d seats", 2L * input$people))
  }
)
