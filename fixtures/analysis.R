# Shared session · synthetic data
df <- data.frame(
  x = 1:12,
  y = c(5, 9, 6, 14, 11, 12, 17, 15, 23, 18, 22, 27)
)

# Fit and inspect
model <- lm(y ~ x, data = df)
results <- summary(model)
round(coef(model), 2)

# A single graphic should appear beside the editor
plot(df,
  pch = 19, col = "#087F77", bty = "l",
  xlab = "Observation", ylab = "Response"
)
abline(model, col = "#3858A4", lwd = 2)
